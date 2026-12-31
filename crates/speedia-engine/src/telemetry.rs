//! Controlled single-thread live telemetry sampler (Stage 6, Decisions D16 & D17).
//!
//! Polls **only** while the Telemetry panel is visible OR the engine is active (`Starting`,
//! `Running`, `Unhealthy`) at 1–2s intervals. When idle (panel closed AND engine stopped),
//! the sampler thread blocks indefinitely on a [`Condvar`] with zero CPU, OS, or HTTP polling.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use speedia_core::hardware::Detected;
use speedia_core::restore::now_unix_ms;
use speedia_core::telemetry::{
    HardwareTelemetrySample, LlamaServerMetrics, MAX_METRICS_RESPONSE_BYTES,
    TELEMETRY_HISTORY_CAPACITY, TelemetryUnavailableCode, compute_effective_throughput,
    parse_llama_metrics,
};
use speedia_platform::Platform;
use sysinfo::{
    CpuRefreshKind, MemoryRefreshKind, Pid, ProcessRefreshKind, ProcessesToUpdate, System,
};

use crate::manager::{EngineManager, EngineRuntimeSnapshot};
use crate::traits::EngineStatus;

/// Default telemetry sampling cadence (1.5 seconds, within D16's 1–2s interval).
pub const DEFAULT_TELEMETRY_INTERVAL: Duration = Duration::from_millis(1500);

/// Timeout for local `http://127.0.0.1:<port>/metrics` polling.
const METRICS_HTTP_TIMEOUT: Duration = Duration::from_millis(800);

/// Single point-in-time telemetry sample emitted to the UI and retained in bounded history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TelemetrySample {
    pub timestamp_unix_ms: u64,
    pub engine_status: EngineStatus,
    pub engine_pid: Option<u32>,
    pub system_cpu_percent: Detected<f32>,
    pub system_ram_used_bytes: Detected<u64>,
    pub system_ram_total_bytes: Detected<u64>,
    pub engine_cpu_percent: Option<f32>,
    pub engine_ram_bytes: Option<u64>,
    pub tokens_per_sec: Detected<f64>,
    pub prompt_tokens_per_sec: Detected<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_unavailable_code: Option<TelemetryUnavailableCode>,
    pub requests_processing: Option<u64>,
    pub hardware: HardwareTelemetrySample,
}

/// Snapshot of telemetry sampler state and bounded recent history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TelemetrySnapshot {
    pub sampling_active: bool,
    pub panel_visible: bool,
    pub engine_active: bool,
    #[serde(default)]
    pub web_clients: usize,
    pub sample_count: u64,
    pub history: Vec<TelemetrySample>,
    pub latest: Option<TelemetrySample>,
}

/// Callback invoked whenever a new [`TelemetrySample`] is produced.
pub type TelemetryListener = Arc<dyn Fn(&TelemetrySample, bool) + Send + Sync>;

/// Callback invoked whenever a new [`TelemetrySample`] is produced for web panel SSE clients.
pub type WebTelemetryListener = Arc<dyn Fn(&TelemetrySample) + Send + Sync>;

struct SamplerSharedState {
    panel_visible: bool,
    engine_active: bool,
    engine_active_gen: u64,
    web_clients: usize,
    shutdown: bool,
    history: VecDeque<TelemetrySample>,
}

impl SamplerSharedState {
    fn should_poll(&self) -> bool {
        !self.shutdown && (self.panel_visible || self.engine_active || self.web_clients > 0)
    }
}

/// Single-thread lifecycle-controlled telemetry sampler enforcing zero polling when idle.
pub struct TelemetrySampler {
    manager: Arc<EngineManager>,
    platform: Arc<dyn Platform>,
    state: Arc<Mutex<SamplerSharedState>>,
    wake: Arc<Condvar>,
    listener: Arc<Mutex<Option<TelemetryListener>>>,
    web_listener: Arc<Mutex<Option<WebTelemetryListener>>>,
    sample_count: Arc<AtomicU64>,
    started_shutdown: AtomicBool,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl std::fmt::Debug for TelemetrySampler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelemetrySampler")
            .field("sample_count", &self.sample_count.load(Ordering::Relaxed))
            .finish()
    }
}

impl TelemetrySampler {
    /// Creates and starts the controlled telemetry worker thread (initially idle / zero-polling).
    pub fn new(manager: Arc<EngineManager>, platform: Arc<dyn Platform>) -> Self {
        Self::with_interval(manager, platform, DEFAULT_TELEMETRY_INTERVAL)
    }

    /// Creates a [`TelemetrySampler`] with an explicit polling interval (useful for tests).
    pub fn with_interval(
        manager: Arc<EngineManager>,
        platform: Arc<dyn Platform>,
        interval: Duration,
    ) -> Self {
        let interval = interval.max(Duration::from_millis(20));
        let state = Arc::new(Mutex::new(SamplerSharedState {
            panel_visible: false,
            engine_active: is_engine_status_active(&manager.snapshot().status),
            engine_active_gen: 0,
            web_clients: 0,
            shutdown: false,
            history: VecDeque::with_capacity(TELEMETRY_HISTORY_CAPACITY),
        }));
        let wake = Arc::new(Condvar::new());
        let listener: Arc<Mutex<Option<TelemetryListener>>> = Arc::new(Mutex::new(None));
        let web_listener: Arc<Mutex<Option<WebTelemetryListener>>> = Arc::new(Mutex::new(None));
        let sample_count = Arc::new(AtomicU64::new(0));

        let worker_ctx = TelemetryWorkerCtx {
            manager: Arc::clone(&manager),
            platform: Arc::clone(&platform),
            state: Arc::clone(&state),
            wake: Arc::clone(&wake),
            listener: Arc::clone(&listener),
            web_listener: Arc::clone(&web_listener),
            sample_count: Arc::clone(&sample_count),
            interval,
        };

        let handle = std::thread::Builder::new()
            .name("speedia-telemetry".to_owned())
            .spawn(move || telemetry_worker_loop(worker_ctx))
            .ok();

        Self {
            manager,
            platform,
            state,
            wake,
            listener,
            web_listener,
            sample_count,
            started_shutdown: AtomicBool::new(false),
            worker: Mutex::new(handle),
        }
    }

    /// Registers a listener invoked on each new telemetry sample with `(sample, panel_visible)`.
    pub fn set_listener(&self, listener: TelemetryListener) {
        if let Ok(mut guard) = self.listener.lock() {
            *guard = Some(listener);
        }
    }

    /// Registers a listener invoked on each new telemetry sample while authenticated web SSE clients are connected.
    pub fn set_web_listener(&self, listener: WebTelemetryListener) {
        if let Ok(mut guard) = self.web_listener.lock() {
            *guard = Some(listener);
        }
    }

    /// Updates whether the UI Telemetry panel is currently visible (and document is not hidden).
    pub fn set_panel_visible(&self, visible: bool) -> TelemetrySnapshot {
        if let Ok(mut guard) = self.state.lock() {
            guard.panel_visible = visible;
            self.wake.notify_all();
        }
        self.snapshot()
    }

    /// Increments the active authenticated web-panel SSE client count, waking telemetry sampling if needed.
    pub fn add_web_client(&self) -> usize {
        if let Ok(mut guard) = self.state.lock() {
            guard.web_clients = guard.web_clients.saturating_add(1);
            let count = guard.web_clients;
            self.wake.notify_all();
            return count;
        }
        0
    }

    /// Decrements the active authenticated web-panel SSE client count, allowing idle zero-polling when 0.
    pub fn remove_web_client(&self) -> usize {
        if let Ok(mut guard) = self.state.lock() {
            guard.web_clients = guard.web_clients.saturating_sub(1);
            let count = guard.web_clients;
            self.wake.notify_all();
            return count;
        }
        0
    }

    /// Returns the number of currently connected web-panel SSE clients.
    pub fn web_client_count(&self) -> usize {
        self.state.lock().map(|g| g.web_clients).unwrap_or(0)
    }

    /// Updates whether the inference engine is currently active (`Starting`, `Running`, `Unhealthy`).
    pub fn set_engine_active(&self, active: bool) {
        if let Ok(mut guard) = self.state.lock() {
            guard.engine_active = active;
            guard.engine_active_gen = guard.engine_active_gen.wrapping_add(1);
            self.wake.notify_all();
        }
    }

    /// Returns whether the Telemetry panel is currently marked visible.
    pub fn is_panel_visible(&self) -> bool {
        self.state.lock().map(|g| g.panel_visible).unwrap_or(false)
    }

    /// Returns the total number of samples collected since startup (0 when strictly idle).
    pub fn sample_count(&self) -> u64 {
        self.sample_count.load(Ordering::Relaxed)
    }

    /// Returns a read-only snapshot of buffered samples without triggering any OS/HTTP polling.
    pub fn snapshot(&self) -> TelemetrySnapshot {
        let Ok(guard) = self.state.lock() else {
            return TelemetrySnapshot {
                sampling_active: false,
                panel_visible: false,
                engine_active: false,
                web_clients: 0,
                sample_count: self.sample_count.load(Ordering::Relaxed),
                history: Vec::new(),
                latest: None,
            };
        };
        let history: Vec<TelemetrySample> = guard.history.iter().cloned().collect();
        let latest = history.last().cloned();
        TelemetrySnapshot {
            sampling_active: guard.should_poll(),
            panel_visible: guard.panel_visible,
            engine_active: guard.engine_active,
            web_clients: guard.web_clients,
            sample_count: self.sample_count.load(Ordering::Relaxed),
            history,
            latest,
        }
    }

    /// Takes a single point-in-time sample synchronously (for CLI `--once` inspection) without
    /// altering background polling policy.
    pub fn sample_once_now(&self) -> TelemetrySample {
        let mut sys = new_minimal_sysinfo();
        if let Some(ref mut s) = sys {
            // Brief baseline for global CPU usage delta.
            s.refresh_cpu_usage();
            std::thread::sleep(Duration::from_millis(120));
        }
        let http = build_loopback_metrics_client();
        let mut prev_metrics: Option<(Option<u32>, LlamaServerMetrics)> = None;
        collect_telemetry_sample(
            &self.manager,
            self.platform.as_ref(),
            sys.as_mut(),
            http.as_ref(),
            &mut prev_metrics,
        )
    }

    /// Stops the background telemetry worker thread cleanly and waits for it to exit.
    pub fn shutdown(&self) {
        if self.started_shutdown.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Ok(mut guard) = self.state.lock() {
            guard.shutdown = true;
            guard.panel_visible = false;
            guard.engine_active = false;
            guard.web_clients = 0;
            self.wake.notify_all();
        }
        if let Ok(mut worker_guard) = self.worker.lock()
            && let Some(handle) = worker_guard.take()
        {
            let _ = handle.join();
        }
    }
}

impl Drop for TelemetrySampler {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Returns `true` when `status` represents an active engine lifecycle phase.
pub fn is_engine_status_active(status: &EngineStatus) -> bool {
    matches!(
        status,
        EngineStatus::Starting | EngineStatus::Running { .. } | EngineStatus::Unhealthy { .. }
    )
}

fn new_minimal_sysinfo() -> Option<System> {
    let mut sys = System::new_with_specifics(
        sysinfo::RefreshKind::nothing()
            .with_cpu(CpuRefreshKind::nothing().with_usage())
            .with_memory(MemoryRefreshKind::nothing().with_ram()),
    )
    .ok()?;
    sys.refresh_cpu_usage();
    Some(sys)
}

fn build_loopback_metrics_client() -> Option<Client> {
    crate::loopback_http::build_loopback_http_client(Some(METRICS_HTTP_TIMEOUT)).ok()
}

struct TelemetryWorkerCtx {
    manager: Arc<EngineManager>,
    platform: Arc<dyn Platform>,
    state: Arc<Mutex<SamplerSharedState>>,
    wake: Arc<Condvar>,
    listener: Arc<Mutex<Option<TelemetryListener>>>,
    web_listener: Arc<Mutex<Option<WebTelemetryListener>>>,
    sample_count: Arc<AtomicU64>,
    interval: Duration,
}

fn telemetry_worker_loop(ctx: TelemetryWorkerCtx) {
    let TelemetryWorkerCtx {
        manager,
        platform,
        state,
        wake,
        listener,
        web_listener,
        sample_count,
        interval,
    } = ctx;
    let mut sys: Option<System> = None;
    let mut http: Option<Client> = None;
    let mut prev_metrics: Option<(Option<u32>, LlamaServerMetrics)> = None;

    loop {
        let (panel_visible, had_web_clients, engine_active_gen_before) = {
            let Ok(mut guard) = state.lock() else {
                return;
            };
            while !guard.shutdown && !guard.should_poll() {
                // Idle: zero polling — park indefinitely until woken by panel visibility,
                // engine start, web SSE client, or shutdown.
                prev_metrics = None;
                guard = match wake.wait(guard) {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
            }
            if guard.shutdown {
                return;
            }
            (
                guard.panel_visible,
                guard.web_clients > 0,
                guard.engine_active_gen,
            )
        };

        if sys.is_none() {
            sys = new_minimal_sysinfo();
        }
        if http.is_none() {
            http = build_loopback_metrics_client();
        }

        let sample = collect_telemetry_sample(
            &manager,
            platform.as_ref(),
            sys.as_mut(),
            http.as_ref(),
            &mut prev_metrics,
        );
        sample_count.fetch_add(1, Ordering::Relaxed);

        let (current_panel_visible, current_web_clients) = {
            let Ok(mut guard) = state.lock() else {
                return;
            };
            if guard.shutdown {
                return;
            }
            if guard.history.len() >= TELEMETRY_HISTORY_CAPACITY {
                guard.history.pop_front();
            }
            guard.history.push_back(sample.clone());
            // Only sync engine_active from this sample if no newer set_engine_active() arrived
            // while OS/HTTP telemetry sampling was in flight.
            if guard.engine_active_gen == engine_active_gen_before {
                guard.engine_active = is_engine_status_active(&sample.engine_status);
            }
            (guard.panel_visible, guard.web_clients > 0)
        };

        let cb = listener.lock().ok().and_then(|g| g.as_ref().cloned());
        if let Some(cb) = cb {
            cb(&sample, panel_visible || current_panel_visible);
        }
        if had_web_clients || current_web_clients {
            let wcb = web_listener.lock().ok().and_then(|g| g.as_ref().cloned());
            if let Some(wcb) = wcb {
                wcb(&sample);
            }
        }

        let Ok(guard) = state.lock() else {
            return;
        };
        if guard.shutdown {
            return;
        }
        if !guard.should_poll() {
            continue;
        }
        let _ = wake.wait_timeout(guard, interval);
    }
}

fn collect_telemetry_sample(
    manager: &EngineManager,
    platform: &dyn Platform,
    sys: Option<&mut System>,
    http: Option<&Client>,
    prev_metrics: &mut Option<(Option<u32>, LlamaServerMetrics)>,
) -> TelemetrySample {
    let snap = manager.snapshot();
    let engine_pid = snap.pid;

    let (
        system_cpu_percent,
        system_ram_used_bytes,
        system_ram_total_bytes,
        engine_cpu_percent,
        engine_ram_bytes,
    ) = if let Some(s) = sys {
        s.refresh_cpu_usage();
        s.refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());

        let cpu_pct = s.global_cpu_usage();
        let cpu_detected = if cpu_pct.is_finite() {
            let clamped = ((cpu_pct.clamp(0.0, 100.0) * 10.0).round()) / 10.0;
            Detected::known(clamped)
        } else {
            Detected::unknown("System CPU usage reading was not finite")
        };

        let total_ram = s.total_memory();
        let used_ram = s.used_memory();
        let ram_total_det = if total_ram > 0 {
            Detected::known(total_ram)
        } else {
            Detected::unknown("Total system RAM unavailable")
        };
        let ram_used_det = if total_ram > 0 {
            Detected::known(used_ram.min(total_ram))
        } else {
            Detected::unknown("Used system RAM unavailable")
        };

        let (proc_cpu, proc_ram) = if let Some(pid_u32) = engine_pid {
            let pid = Pid::from_u32(pid_u32);
            s.refresh_processes_specifics(
                ProcessesToUpdate::Some(&[pid]),
                true,
                ProcessRefreshKind::nothing().with_memory().with_cpu(),
            );
            let logical_cpus = (s.cpus().len().max(1)) as f32;
            match s.process(pid) {
                Some(proc_info) => {
                    let raw_cpu = proc_info.cpu_usage();
                    let norm_cpu = if raw_cpu.is_finite() {
                        Some((((raw_cpu / logical_cpus).clamp(0.0, 100.0) * 10.0).round()) / 10.0)
                    } else {
                        None
                    };
                    (norm_cpu, Some(proc_info.memory()))
                }
                None => (None, None),
            }
        } else {
            (None, None)
        };

        (
            cpu_detected,
            ram_used_det,
            ram_total_det,
            proc_cpu,
            proc_ram,
        )
    } else {
        (
            Detected::unknown("System CPU sampler unavailable"),
            Detected::unknown("System RAM sampler unavailable"),
            Detected::unknown("Total system RAM unavailable"),
            None,
            None,
        )
    };

    let api_key = manager.active_api_key();
    let (tokens_per_sec, prompt_tokens_per_sec, tokens_unavailable_code, requests_processing) =
        poll_server_metrics(&snap, http, api_key.as_deref(), prev_metrics);

    let hardware = platform.hardware_telemetry();

    TelemetrySample {
        timestamp_unix_ms: now_unix_ms(),
        engine_status: snap.status,
        engine_pid,
        system_cpu_percent,
        system_ram_used_bytes,
        system_ram_total_bytes,
        engine_cpu_percent,
        engine_ram_bytes,
        tokens_per_sec,
        prompt_tokens_per_sec,
        tokens_unavailable_code,
        requests_processing,
        hardware,
    }
}

fn poll_server_metrics(
    snap: &EngineRuntimeSnapshot,
    http: Option<&Client>,
    api_key: Option<&str>,
    prev_metrics: &mut Option<(Option<u32>, LlamaServerMetrics)>,
) -> (
    Detected<f64>,
    Detected<f64>,
    Option<TelemetryUnavailableCode>,
    Option<u64>,
) {
    let EngineStatus::Running { endpoint, pid } = &snap.status else {
        *prev_metrics = None;
        let reason = "Engine is not running.".to_owned();
        return (
            Detected::unknown(reason.clone()),
            Detected::unknown(reason),
            Some(TelemetryUnavailableCode::EngineNotRunning),
            None,
        );
    };

    if !snap.metrics_enabled {
        *prev_metrics = None;
        let (reason, code) = match snap.engine_kind {
            crate::traits::EngineKind::Ollama => (
                "Ollama does not expose a live tokens/s /metrics endpoint.".to_owned(),
                TelemetryUnavailableCode::MetricsNotExposedByOllama,
            ),
            crate::traits::EngineKind::LlamaCpp => (
                "Installed llama.cpp build does not support --metrics.".to_owned(),
                TelemetryUnavailableCode::MetricsUnsupportedByBuild,
            ),
        };
        return (
            Detected::unknown(reason.clone()),
            Detected::unknown(reason),
            Some(code),
            None,
        );
    }

    let Some(metrics_url) = build_strict_loopback_metrics_url(endpoint) else {
        *prev_metrics = None;
        let reason = "Refused non-loopback metrics endpoint.".to_owned();
        return (
            Detected::unknown(reason.clone()),
            Detected::unknown(reason),
            Some(TelemetryUnavailableCode::MetricsEndpointError),
            None,
        );
    };

    let Some(client) = http else {
        let reason = "Local HTTP metrics client unavailable.".to_owned();
        return (
            Detected::unknown(reason.clone()),
            Detected::unknown(reason),
            Some(TelemetryUnavailableCode::MetricsEndpointError),
            None,
        );
    };

    let body = match fetch_bounded_metrics_body(client, &metrics_url, api_key) {
        Ok(text) => text,
        Err(err) => {
            let reason = format!("Could not read local /metrics endpoint: {err}");
            return (
                Detected::unknown(reason.clone()),
                Detected::unknown(reason),
                Some(TelemetryUnavailableCode::MetricsEndpointError),
                None,
            );
        }
    };

    let Some(parsed) = parse_llama_metrics(&body) else {
        let reason =
            "Server /metrics output did not contain recognized llama.cpp metrics.".to_owned();
        return (
            Detected::unknown(reason.clone()),
            Detected::unknown(reason),
            Some(TelemetryUnavailableCode::MetricsEndpointError),
            None,
        );
    };

    let prev_for_same_pid = prev_metrics
        .as_ref()
        .filter(|(prev_pid, _)| prev_pid == pid)
        .map(|(_, m)| m);

    let (gen_tps, prompt_tps) = compute_effective_throughput(&parsed, prev_for_same_pid);
    let requests_processing = parsed.requests_processing;
    *prev_metrics = Some((*pid, parsed));

    let gen_detected = gen_tps
        .map(Detected::known)
        .unwrap_or_else(|| Detected::unknown("Generation throughput metric absent from /metrics."));
    let prompt_detected = prompt_tps
        .map(Detected::known)
        .unwrap_or_else(|| Detected::unknown("Prompt throughput metric absent from /metrics."));
    let code = if gen_detected.is_known() {
        None
    } else {
        Some(TelemetryUnavailableCode::MetricsEndpointError)
    };

    (gen_detected, prompt_detected, code, requests_processing)
}

/// Validates that `endpoint` is strictly `http://127.0.0.1:<port>` (Decision D3 & D17)
/// and appends `/metrics`.
pub fn build_strict_loopback_metrics_url(endpoint: &str) -> Option<String> {
    let trimmed = endpoint.trim().trim_end_matches('/');
    let port_str = trimmed.strip_prefix("http://127.0.0.1:")?;
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port: u16 = port_str.parse().ok()?;
    if port == 0 {
        return None;
    }
    Some(format!("http://127.0.0.1:{port}/metrics"))
}

fn fetch_bounded_metrics_body(
    client: &Client,
    url: &str,
    api_key: Option<&str>,
) -> Result<String, String> {
    let mut req = client.get(url);
    if let Some(key) = api_key {
        req = req.bearer_auth(key);
    }
    let resp = req.send().map_err(|e| e.to_string())?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("HTTP {}", status.as_u16()));
    }
    crate::loopback_http::read_bounded_http_body(resp, MAX_METRICS_RESPONSE_BYTES)
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::SpeediaPaths;
    use speedia_platform::MockPlatform;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn strict_loopback_metrics_url_accepts_only_127_0_0_1() {
        assert_eq!(
            build_strict_loopback_metrics_url("http://127.0.0.1:8080"),
            Some("http://127.0.0.1:8080/metrics".to_owned())
        );
        assert_eq!(
            build_strict_loopback_metrics_url("http://127.0.0.1:18080/"),
            Some("http://127.0.0.1:18080/metrics".to_owned())
        );
        assert_eq!(
            build_strict_loopback_metrics_url("http://localhost:8080"),
            None
        );
        assert_eq!(
            build_strict_loopback_metrics_url("http://0.0.0.0:8080"),
            None
        );
        assert_eq!(
            build_strict_loopback_metrics_url("http://127.0.0.1:0"),
            None
        );
        assert_eq!(
            build_strict_loopback_metrics_url("http://127.0.0.1:8080@evil.example"),
            None
        );
    }

    #[test]
    fn sampler_does_zero_polling_when_panel_closed_and_engine_stopped() {
        let root = std::env::temp_dir().join(format!(
            "speedia_telemetry_idle_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        let platform = Arc::new(MockPlatform::windows_with_high_performance());
        let guard = Arc::new(speedia_platform::SystemGuard::new(
            paths.restore_journal_path(),
            platform.clone(),
            true,
        ));
        let manager = Arc::new(EngineManager::with_system_guard(paths, guard));

        let sampler =
            TelemetrySampler::with_interval(manager, platform.clone(), Duration::from_millis(25));

        let callback_count = Arc::new(AtomicUsize::new(0));
        let cb_clone = Arc::clone(&callback_count);
        sampler.set_listener(Arc::new(move |_sample, _visible| {
            cb_clone.fetch_add(1, Ordering::SeqCst);
        }));

        // Idle for 150ms (> 6 intervals): ZERO samples and ZERO platform calls!
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(sampler.sample_count(), 0);
        assert_eq!(platform.hardware_telemetry_call_count(), 0);
        assert_eq!(callback_count.load(Ordering::SeqCst), 0);
        assert!(!sampler.snapshot().sampling_active);

        // Open telemetry panel -> polling starts immediately.
        let snap_open = sampler.set_panel_visible(true);
        assert!(snap_open.panel_visible);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while sampler.sample_count() == 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let active_samples = sampler.sample_count();
        assert!(
            active_samples >= 1,
            "expected samples while panel visible, got {active_samples}"
        );
        assert!(platform.hardware_telemetry_call_count() >= 1);

        // Close panel while engine still stopped -> polling stops immediately.
        sampler.set_panel_visible(false);
        // Allow any in-flight sample tick to complete, then assert zero further samples.
        std::thread::sleep(Duration::from_millis(120));
        let count_after_close = sampler.sample_count();
        let platform_calls_after_close = platform.hardware_telemetry_call_count();

        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(
            sampler.sample_count(),
            count_after_close,
            "sampler must stop polling when panel closes and engine is stopped"
        );
        assert_eq!(
            platform.hardware_telemetry_call_count(),
            platform_calls_after_close
        );

        sampler.shutdown();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sampler_polls_while_web_sse_client_connected_and_returns_to_zero_polling_on_disconnect() {
        let root = std::env::temp_dir().join(format!(
            "speedia_telemetry_web_client_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        let platform = Arc::new(MockPlatform::windows_with_high_performance());
        let guard = Arc::new(speedia_platform::SystemGuard::new(
            paths.restore_journal_path(),
            platform.clone(),
            true,
        ));
        let manager = Arc::new(EngineManager::with_system_guard(paths, guard));
        let sampler =
            TelemetrySampler::with_interval(manager, platform.clone(), Duration::from_millis(25));

        let web_events = Arc::new(AtomicUsize::new(0));
        let web_events_clone = Arc::clone(&web_events);
        sampler.set_web_listener(Arc::new(move |_sample| {
            web_events_clone.fetch_add(1, Ordering::SeqCst);
        }));

        // Zero polling with no desktop panel, stopped engine, and 0 web clients.
        std::thread::sleep(Duration::from_millis(120));
        assert_eq!(sampler.sample_count(), 0);
        assert_eq!(web_events.load(Ordering::SeqCst), 0);
        assert_eq!(sampler.web_client_count(), 0);

        // First web SSE client connects -> wakes polling and triggers web_listener.
        assert_eq!(sampler.add_web_client(), 1);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while web_events.load(Ordering::SeqCst) == 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(web_events.load(Ordering::SeqCst) >= 1);
        assert!(sampler.snapshot().sampling_active);
        assert_eq!(sampler.snapshot().web_clients, 1);

        // Last web SSE client disconnects -> returns to zero polling.
        assert_eq!(sampler.remove_web_client(), 0);
        std::thread::sleep(Duration::from_millis(120));
        let count_after = sampler.sample_count();
        let web_after = web_events.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(180));
        assert_eq!(sampler.sample_count(), count_after);
        assert_eq!(web_events.load(Ordering::SeqCst), web_after);
        assert!(!sampler.snapshot().sampling_active);

        sampler.shutdown();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ollama_metrics_reports_dedicated_unavailable_code_without_blaming_llama_cpp() {
        let snap = EngineRuntimeSnapshot {
            engine_kind: crate::traits::EngineKind::Ollama,
            status: EngineStatus::Running {
                pid: Some(42),
                endpoint: "http://127.0.0.1:11434".to_owned(),
            },
            binary_path: None,
            active_model: None,
            endpoint: Some("http://127.0.0.1:11434".to_owned()),
            pid: Some(42),
            command_args: Vec::new(),
            env_vars: Vec::new(),
            command_line: None,
            omitted_flags: Vec::new(),
            restart_attempts: 0,
            max_restart_attempts: 0,
            auto_restart_enabled: false,
            idle_timeout_secs: None,
            idle_remaining_secs: None,
            last_note: None,
            last_note_code: None,
            log_file_path: std::path::PathBuf::new(),
            safety_warnings: Vec::new(),
            metrics_enabled: false,
            api_key_protected: false,
            router_bridge_active: false,
        };
        let mut prev = None;
        let (gen_tps, _pp, code, _req) = poll_server_metrics(&snap, None, None, &mut prev);
        assert_eq!(
            code,
            Some(TelemetryUnavailableCode::MetricsNotExposedByOllama)
        );
        assert!(matches!(
            gen_tps,
            Detected::Unknown { ref reason } if !reason.to_ascii_lowercase().contains("llama.cpp")
        ));
    }
}
