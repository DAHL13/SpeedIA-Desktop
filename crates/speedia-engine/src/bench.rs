//! `llama-bench` binary discovery, probing, and subprocess driver for Stage 5 autotuning.

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use speedia_core::engine_config::{SupportedFlags, parse_llama_version};
use speedia_core::gguf::ModelInfo;
use speedia_core::hardware::{HardwareFingerprint, parse_llama_list_devices};
use speedia_core::profile::{ResolvedProfile, resolve_builtin_profiles};
use speedia_core::tuner::{
    BenchCacheKey, BenchCacheStore, BenchCapabilities, BenchFailureKind, BenchMeasurement,
    BenchRunParams, BenchRunner, BenchWorkload, DEFAULT_TRIAL_TIMEOUT_SECS, MAX_TIME_BUDGET_SECS,
    TunerInput, TunerOptions, TunerOutcome, TunerProgressEvent, TunerReport,
    build_llama_bench_args, hydrate_builtin_profiles_from_report, is_oom_output,
    parse_llama_bench_json, run_autotune_with_io_lock,
};
use speedia_core::{CoreError, OptimizationGoal};

use speedia_platform::InstanceLock;

use crate::EngineError;
use crate::discovery::{
    ApprovedEngineBinary, discover_engines, load_settings_or_quarantine,
    resolve_active_server_binary,
};
use crate::job_object::{ProcessJobGuard, poll_child_exit_and_cleanup, terminate_child_and_guard};
use crate::paths::SpeediaPaths;
use crate::probe::{
    DEFAULT_PROBE_TIMEOUT, EngineProbeResult, configure_background_command, run_probe_command,
};

/// Probe summary for a discovered `llama-bench` executable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BenchBinaryProbe {
    pub binary_path: PathBuf,
    pub capabilities: BenchCapabilities,
}

/// Engine version and backend metadata used to key `bench_cache.json` and `tuner_checkpoint.json`.
///
/// Matches `run_autotune_with_engine` (V-04): prefers probed `llama-bench` metadata and falls
/// back to `llama-server` probe metadata only when no approved `llama-bench` binary exists.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BenchCacheIdentity {
    pub engine_version: Option<String>,
    pub engine_backends: Vec<String>,
}

impl BenchCacheIdentity {
    /// Builds cache identity from `llama-bench` probe metadata when available,
    /// falling back to `llama-server` probe metadata otherwise.
    pub fn from_probes(
        bench_probe: Option<&BenchBinaryProbe>,
        server_probe: Option<&EngineProbeResult>,
    ) -> Self {
        if let Some(bp) = bench_probe {
            Self {
                engine_version: bp.capabilities.version.clone(),
                engine_backends: bp.capabilities.backends.clone(),
            }
        } else {
            Self {
                engine_version: server_probe.and_then(|p| p.version.clone()),
                engine_backends: server_probe.map(|p| p.backends.clone()).unwrap_or_default(),
            }
        }
    }
}

/// Resolves [`BenchCacheIdentity`] for `paths`, probing an approved `llama-bench` binary
/// (matching `run_autotune_with_engine`) and falling back to `server_probe` when unavailable.
pub fn resolve_bench_cache_identity(
    paths: &SpeediaPaths,
    explicit_server_or_bench: Option<&Path>,
    server_probe: Option<&EngineProbeResult>,
) -> BenchCacheIdentity {
    let bench_probe = resolve_approved_bench_binary(paths, explicit_server_or_bench)
        .ok()
        .and_then(|approved| probe_llama_bench_approved(&approved).ok());
    BenchCacheIdentity::from_probes(bench_probe.as_ref(), server_probe)
}

/// Inputs used to query `bench_cache.json` for an environment-compatible autotuner report.
#[derive(Debug, Clone, Copy)]
pub struct BenchCacheQuery<'a> {
    pub paths: &'a SpeediaPaths,
    pub hardware: &'a HardwareFingerprint,
    pub model: &'a ModelInfo,
    pub identity: &'a BenchCacheIdentity,
    pub allow_kv_quality_loss: bool,
    pub goal: Option<OptimizationGoal>,
    pub workload: Option<&'a BenchWorkload>,
    pub bench_io_lock: Option<&'a Mutex<()>>,
}

impl<'a> BenchCacheQuery<'a> {
    /// Creates an environment lookup matching the desktop app (`allow_kv_quality_loss = false`,
    /// `goal = None`, `workload = None`) while incorporating hardware, power state, and engine identity.
    pub fn for_environment(
        paths: &'a SpeediaPaths,
        hardware: &'a HardwareFingerprint,
        model: &'a ModelInfo,
        identity: &'a BenchCacheIdentity,
        bench_io_lock: Option<&'a Mutex<()>>,
    ) -> Self {
        Self {
            paths,
            hardware,
            model,
            identity,
            allow_kv_quality_loss: false,
            goal: None,
            workload: None,
            bench_io_lock,
        }
    }

    /// Builds the [`BenchCacheKey`] incorporating model, quantization, engine version, backends,
    /// hardware hash, power state, KV quality-loss policy, goal, and workload signature.
    pub fn cache_key(&self) -> BenchCacheKey {
        BenchCacheKey::build_full(
            self.model,
            self.identity.engine_version.as_deref(),
            &self.identity.engine_backends,
            self.hardware,
            self.allow_kv_quality_loss,
            self.goal,
            self.workload,
        )
    }
}

/// Partial-cache status attached when profiles are hydrated from an incomplete bench run (D11).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartialCacheNotice {
    pub steps_done: u32,
    pub steps_total: u32,
}

/// Result of querying `bench_cache.json`.
#[derive(Debug, Clone)]
pub struct CachedReportLookupResult {
    pub report: Option<TunerReport>,
    pub partial_cache: Option<PartialCacheNotice>,
    pub cache_warning: Option<String>,
}

/// Loads `bench_cache.json` (quarantining corrupt files and optionally synchronizing on
/// `query.bench_io_lock`) and returns the latest matching [`TunerReport`] with `from_cache = true`.
pub fn find_cached_tuner_report_for_paths(query: &BenchCacheQuery<'_>) -> CachedReportLookupResult {
    let cache_path = query.paths.bench_cache_path();
    let (store, cache_warning) = match query.bench_io_lock {
        Some(lock) => {
            let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            BenchCacheStore::load_or_quarantine(&cache_path)
        }
        None => BenchCacheStore::load_or_quarantine(&cache_path),
    };
    let key = query.cache_key();
    let (report, partial_cache) = match store.find_for_environment(&key) {
        Some(entry) => {
            let mut rep = entry.report.clone();
            rep.from_cache = true;
            let partial = if !entry.complete {
                let done = entry
                    .steps_done
                    .or(rep.steps_done)
                    .unwrap_or_else(|| u32::try_from(rep.trials.len()).unwrap_or(0));
                let total = entry
                    .steps_total
                    .or(rep.steps_total)
                    .unwrap_or(done)
                    .max(done);
                Some(PartialCacheNotice {
                    steps_done: done,
                    steps_total: total,
                })
            } else {
                None
            };
            (Some(rep), partial)
        }
        None => (None, None),
    };
    CachedReportLookupResult {
        report,
        partial_cache,
        cache_warning,
    }
}

/// Provenance of a resolved built-in profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuiltinProfileSource {
    /// Hydrated from a matching autotuner report in `bench_cache.json`.
    Cache,
    /// Computed from cold Section 6.6 heuristics.
    Heuristic,
}

/// Grouped inputs for resolving built-in profiles and hydrating them from `bench_cache.json`.
#[derive(Debug, Clone, Copy)]
pub struct BuiltinProfileResolutionRequest<'a> {
    pub paths: &'a SpeediaPaths,
    pub hardware: &'a HardwareFingerprint,
    pub model: Option<&'a ModelInfo>,
    pub supported_flags: Option<&'a SupportedFlags>,
    pub cache_identity: &'a BenchCacheIdentity,
    pub host: &'a str,
    pub port: u16,
    pub allow_kv_quality_loss: bool,
    pub bench_io_lock: Option<&'a Mutex<()>>,
}

/// Resolved built-in profiles alongside cache-hit provenance and any cache quarantine warning.
#[derive(Debug, Clone)]
pub struct BuiltinProfileResolution {
    pub profiles: Vec<ResolvedProfile>,
    pub cached_report: Option<TunerReport>,
    pub hydrated_goals: Vec<OptimizationGoal>,
    pub partial_cache: Option<PartialCacheNotice>,
    pub cache_warning: Option<String>,
}

impl BuiltinProfileResolution {
    /// Returns whether `goal` was hydrated from `bench_cache.json` or resolved from heuristics.
    pub fn source_for_goal(&self, goal: OptimizationGoal) -> BuiltinProfileSource {
        if self.hydrated_goals.contains(&goal) {
            BuiltinProfileSource::Cache
        } else {
            BuiltinProfileSource::Heuristic
        }
    }

    /// Consumes the resolution and pairs each built-in profile with its cache/heuristic source.
    pub fn into_profiles_with_source(self) -> Vec<(ResolvedProfile, BuiltinProfileSource)> {
        let hydrated = self.hydrated_goals;
        self.profiles
            .into_iter()
            .map(|resolved| {
                let source = if hydrated.contains(&resolved.profile.goal) {
                    BuiltinProfileSource::Cache
                } else {
                    BuiltinProfileSource::Heuristic
                };
                (resolved, source)
            })
            .collect()
    }
}

/// Resolves the three built-in profiles and hydrates any matching entries from `bench_cache.json`.
///
/// Shared by both the desktop app (`src-tauri`) and `speedia-cli` so cache key construction,
/// `config.model_path` binding, and runtime `host`/`port` preservation stay identical.
pub fn resolve_builtin_profiles_with_cache(
    request: &BuiltinProfileResolutionRequest<'_>,
) -> BuiltinProfileResolution {
    let mut profiles = resolve_builtin_profiles(
        request.hardware,
        request.model,
        request.supported_flags,
        request.host,
        request.port,
    );

    let Some(model_info) = request.model else {
        return BuiltinProfileResolution {
            profiles,
            cached_report: None,
            hydrated_goals: Vec::new(),
            partial_cache: None,
            cache_warning: None,
        };
    };

    let mut query = BenchCacheQuery::for_environment(
        request.paths,
        request.hardware,
        model_info,
        request.cache_identity,
        request.bench_io_lock,
    );
    query.allow_kv_quality_loss = request.allow_kv_quality_loss;

    let lookup = find_cached_tuner_report_for_paths(&query);
    let hydrated_goals = lookup.report.as_ref().map_or_else(Vec::new, |report| {
        hydrate_builtin_profiles_from_report(
            &mut profiles,
            report,
            &model_info.path,
            request.host,
            request.port,
        )
    });

    BuiltinProfileResolution {
        profiles,
        cached_report: lookup.report,
        hydrated_goals,
        partial_cache: lookup.partial_cache,
        cache_warning: lookup.cache_warning,
    }
}

fn bench_exe_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "llama-bench.exe"
    } else {
        "llama-bench"
    }
}

/// Resolves and verifies an [`ApprovedEngineBinary`] for `llama-bench`.
pub fn resolve_approved_bench_binary(
    paths: &SpeediaPaths,
    explicit: Option<&Path>,
) -> Result<ApprovedEngineBinary, EngineError> {
    let bench_name = bench_exe_name();

    let resolved = if let Some(path) = explicit {
        find_bench_near(path, bench_name).ok_or_else(|| EngineError::NotFound {
            engine: format!("llama-bench near '{}'", path.display()),
        })?
    } else {
        let from_active = resolve_active_server_binary(paths, None)
            .ok()
            .and_then(|srv| find_bench_near(&srv, bench_name));

        let from_discovered = if from_active.is_some() {
            from_active
        } else {
            let (settings, _) = load_settings_or_quarantine(paths);
            discover_engines(paths, &settings)
                .into_iter()
                .filter(|e| e.accepted)
                .find_map(|e| find_bench_near(&e.binary_path, bench_name))
        };

        from_discovered
            .or_else(|| find_bench_in_path(bench_name))
            .ok_or_else(|| EngineError::NotFound {
                engine: bench_name.to_owned(),
            })?
    };

    ApprovedEngineBinary::verify_expected_exe(paths, &resolved, bench_name)
}

/// Resolves a `llama-bench` executable from an explicit path (file or directory),
/// sibling of the active/discovered `llama-server`, or system `PATH`.
///
/// Enforces fail-closed user acceptance if the resolved binary lives inside a managed install dir.
pub fn resolve_bench_binary(
    paths: &SpeediaPaths,
    explicit: Option<&Path>,
) -> Result<PathBuf, EngineError> {
    resolve_approved_bench_binary(paths, explicit).map(ApprovedEngineBinary::into_path_buf)
}

fn find_bench_near(path: &Path, bench_name: &str) -> Option<PathBuf> {
    if crate::discovery::validate_local_path(path).is_err() {
        return None;
    }
    if path.is_file() {
        if crate::discovery::matches_exe_name(path, bench_name) {
            return Some(path.to_path_buf());
        }
        if let Some(parent) = path.parent() {
            let sibling = parent.join(bench_name);
            if sibling.is_file() {
                return Some(sibling);
            }
        }
        return None;
    }

    if path.is_dir() {
        let direct = path.join(bench_name);
        if direct.is_file() {
            return Some(direct);
        }
        let in_bin = path.join("build").join("bin").join(bench_name);
        if in_bin.is_file() {
            return Some(in_bin);
        }
    }
    None
}

fn find_bench_in_path(bench_name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(bench_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Probes an already-approved `llama-bench` binary for `--version`, `--help`, and `--list-devices`.
pub fn probe_llama_bench_approved(
    binary: &ApprovedEngineBinary,
) -> Result<BenchBinaryProbe, EngineError> {
    probe_llama_bench_approved_with_cancel(binary, None)
}

/// Probes an approved `llama-bench` binary while honoring an optional cooperative `cancel_flag`.
pub fn probe_llama_bench_approved_with_cancel(
    binary: &ApprovedEngineBinary,
    cancel_flag: Option<&AtomicBool>,
) -> Result<BenchBinaryProbe, EngineError> {
    let binary_path = binary.as_path();

    let version = run_simple_capture(binary_path, &["--version"], true, cancel_flag)
        .ok()
        .and_then(|out| parse_llama_version(&out));

    let help_text = run_simple_capture(binary_path, &["--help"], true, cancel_flag)?;
    let preliminary = BenchCapabilities::from_help(&help_text, version.clone(), Vec::new());

    let mut backend_set = BTreeSet::new();
    if preliminary.supported_flags.supports("--list-devices")
        && let Ok(devs_out) =
            run_simple_capture(binary_path, &["--list-devices"], false, cancel_flag)
    {
        for dev in parse_llama_list_devices(&devs_out) {
            if !dev.backend.is_empty() {
                backend_set.insert(dev.backend);
            }
        }
    }
    if backend_set.is_empty() {
        backend_set.insert("cpu".to_owned());
    }

    let capabilities =
        BenchCapabilities::from_help(&help_text, version, backend_set.into_iter().collect());

    Ok(BenchBinaryProbe {
        binary_path: binary_path.to_path_buf(),
        capabilities,
    })
}

/// Probes `llama-bench` for `--version`, `--help`, and `--list-devices` after verifying approval.
pub fn probe_llama_bench(binary_path: &Path) -> Result<BenchBinaryProbe, EngineError> {
    let paths = SpeediaPaths::resolve()?;
    let approved = ApprovedEngineBinary::verify(&paths, binary_path)?;
    probe_llama_bench_approved(&approved)
}

fn run_simple_capture(
    binary_path: &Path,
    args: &[&str],
    allow_help_exit: bool,
    cancel_flag: Option<&AtomicBool>,
) -> Result<String, EngineError> {
    let (status, stdout, stderr) =
        run_probe_command(binary_path, args, DEFAULT_PROBE_TIMEOUT, cancel_flag)?;
    let combined = if stderr.is_empty() {
        stdout
    } else if stdout.is_empty() {
        stderr
    } else {
        format!("{stdout}\n{stderr}")
    };

    if status.success()
        || (allow_help_exit
            && (combined.contains("--help")
                || combined.contains("--model")
                || combined.contains("--version")))
    {
        Ok(combined)
    } else {
        Err(EngineError::Runtime(format!(
            "'{}' {:?} exited with {}: {}",
            binary_path.display(),
            args,
            status,
            combined.trim()
        )))
    }
}

/// Subprocess driver executing an approved `llama-bench` binary with Job Object containment,
/// cancellation, timeout enforcement, warmup handling, and OOM detection.
#[derive(Debug, Clone)]
pub struct LlamaBenchDriver {
    pub binary: ApprovedEngineBinary,
    pub capabilities: BenchCapabilities,
    pub cancel_flag: Arc<AtomicBool>,
}

impl LlamaBenchDriver {
    /// Creates a new driver around an approved, probed `llama-bench` binary and shared cancellation flag.
    pub fn new(
        binary: ApprovedEngineBinary,
        capabilities: BenchCapabilities,
        cancel_flag: Arc<AtomicBool>,
    ) -> Self {
        Self {
            binary,
            capabilities,
            cancel_flag,
        }
    }

    fn execute_once(
        &self,
        args: &[String],
        deadline: Instant,
    ) -> Result<(String, String, u64), BenchFailureKind> {
        if self.cancel_flag.load(Ordering::SeqCst) {
            return Err(BenchFailureKind::Cancelled);
        }
        if Instant::now() >= deadline {
            return Err(BenchFailureKind::Timeout);
        }

        let started = Instant::now();
        let mut cmd = Command::new(self.binary.as_path());
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(parent) = self.binary.as_path().parent()
            && !parent.as_os_str().is_empty()
        {
            cmd.current_dir(parent);
        }
        configure_background_command(&mut cmd);

        let (mut child, mut job_guard) =
            ProcessJobGuard::spawn_attached(&mut cmd).map_err(|err| {
                BenchFailureKind::ProcessError {
                    detail: format!(
                        "failed to spawn '{}' inside Job Object: {err}",
                        self.binary.as_path().display()
                    ),
                }
            })?;

        let (stdout_tx, stdout_rx) = std::sync::mpsc::sync_channel(1);
        let (stderr_tx, stderr_rx) = std::sync::mpsc::sync_channel(1);
        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();

        thread::spawn(move || {
            let _ = stdout_tx.send(read_pipe_all(stdout_pipe));
        });
        thread::spawn(move || {
            let _ = stderr_tx.send(read_pipe_all(stderr_pipe));
        });

        const PIPE_JOIN_TIMEOUT: Duration = Duration::from_millis(500);
        let exit_status = loop {
            if self.cancel_flag.load(Ordering::SeqCst) {
                terminate_child_and_guard(&mut child, Some(&mut job_guard));
                let _ = stdout_rx.recv_timeout(PIPE_JOIN_TIMEOUT);
                let _ = stderr_rx.recv_timeout(PIPE_JOIN_TIMEOUT);
                return Err(BenchFailureKind::Cancelled);
            }
            if Instant::now() >= deadline {
                terminate_child_and_guard(&mut child, Some(&mut job_guard));
                let _ = stdout_rx.recv_timeout(PIPE_JOIN_TIMEOUT);
                let _ = stderr_rx.recv_timeout(PIPE_JOIN_TIMEOUT);
                return Err(BenchFailureKind::Timeout);
            }
            match poll_child_exit_and_cleanup(&mut child, Some(&mut job_guard)) {
                Ok(Some(status)) => break status,
                Ok(None) => thread::sleep(Duration::from_millis(50)),
                Err(err) => {
                    terminate_child_and_guard(&mut child, Some(&mut job_guard));
                    let _ = stdout_rx.recv_timeout(PIPE_JOIN_TIMEOUT);
                    let _ = stderr_rx.recv_timeout(PIPE_JOIN_TIMEOUT);
                    return Err(BenchFailureKind::ProcessError {
                        detail: format!("failed polling llama-bench: {err}"),
                    });
                }
            }
        };

        job_guard.terminate_and_disarm();
        let stdout = stdout_rx
            .recv_timeout(PIPE_JOIN_TIMEOUT)
            .unwrap_or_default();
        let stderr = stderr_rx
            .recv_timeout(PIPE_JOIN_TIMEOUT)
            .unwrap_or_default();
        let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

        if !exit_status.success() {
            if is_oom_output(&stderr, &stdout) {
                let detail = stderr
                    .lines()
                    .rev()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("out of memory")
                    .trim()
                    .to_owned();
                return Err(BenchFailureKind::OutOfMemory { detail });
            }
            let tail = stderr
                .lines()
                .rev()
                .take(4)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join(" | ");
            return Err(BenchFailureKind::ProcessError {
                detail: format!("exit {exit_status}: {tail}"),
            });
        }

        Ok((stdout, stderr, elapsed_ms))
    }
}

fn compute_bench_deadline(now: Instant, remaining_budget: Duration) -> Instant {
    let capped = remaining_budget.min(Duration::from_secs(MAX_TIME_BUDGET_SECS));
    now.checked_add(capped)
        .or_else(|| now.checked_add(Duration::from_secs(DEFAULT_TRIAL_TIMEOUT_SECS)))
        .unwrap_or(now)
}

impl BenchRunner for LlamaBenchDriver {
    fn capabilities(&self) -> &BenchCapabilities {
        &self.capabilities
    }

    fn run_bench(
        &self,
        params: &BenchRunParams,
        remaining_budget: Duration,
    ) -> Result<BenchMeasurement, BenchFailureKind> {
        let deadline = compute_bench_deadline(Instant::now(), remaining_budget);

        // If `llama-bench` lacks built-in warmup (no `--no-warmup` flag), run 1 discarded warmup first.
        if !self.capabilities.has_no_warmup {
            let mut warmup_params = params.clone();
            warmup_params.repetitions = 1;
            let warmup_args =
                build_llama_bench_args(&warmup_params, Some(&self.capabilities), false);
            let _ = self.execute_once(&warmup_args, deadline)?;
        }

        // When `--no-warmup` IS advertised, omitting it lets `llama-bench` execute its native
        // discarded warmup run inside the same model load before collecting `-r <n>` repetitions.
        let args = build_llama_bench_args(params, Some(&self.capabilities), false);
        let (stdout, stderr, elapsed_ms) = self.execute_once(&args, deadline)?;
        let mut meas = parse_llama_bench_json(&stdout).map_err(|err| match err {
            BenchFailureKind::InvalidOutput { detail } if is_oom_output(&stderr, &stdout) => {
                BenchFailureKind::OutOfMemory { detail }
            }
            other => other,
        })?;
        meas.elapsed_ms = elapsed_ms;
        meas.warmup_discarded = true;
        Ok(meas)
    }

    fn is_cancelled(&self) -> bool {
        self.cancel_flag.load(Ordering::SeqCst)
    }
}

/// Maximum bytes retained per line when draining `llama-bench` stdout/stderr (64 KiB).
pub const MAX_BENCH_PIPE_LINE_BYTES: usize = 64 * 1024;

/// Maximum total bytes retained from a `llama-bench` stdout/stderr pipe (8 MiB).
pub const MAX_BENCH_PIPE_TOTAL_BYTES: usize = 8 * 1024 * 1024;

fn read_pipe_all<R: std::io::Read>(pipe: Option<R>) -> String {
    read_pipe_bounded(pipe, MAX_BENCH_PIPE_LINE_BYTES, MAX_BENCH_PIPE_TOTAL_BYTES)
}

fn read_pipe_bounded<R: std::io::Read>(
    pipe: Option<R>,
    max_line_bytes: usize,
    max_total_bytes: usize,
) -> String {
    let Some(reader) = pipe else {
        return String::new();
    };
    let mut buf = BufReader::new(reader);
    let mut out = String::new();
    let mut line_buf: Vec<u8> = Vec::new();
    let mut line_truncated = false;

    loop {
        let available = match buf.fill_buf() {
            Ok([]) => break,
            Ok(data) => data,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };

        if let Some(nl_pos) = available.iter().position(|&b| b == b'\n') {
            if out.len() < max_total_bytes && !line_truncated {
                let slice = &available[..nl_pos];
                let remaining = max_line_bytes.saturating_sub(line_buf.len());
                line_buf.extend_from_slice(&slice[..slice.len().min(remaining)]);
            }
            buf.consume(nl_pos + 1);
            append_lossy_bounded_line(&mut out, &mut line_buf, true, max_total_bytes);
            line_truncated = false;
        } else {
            let len = available.len();
            if out.len() < max_total_bytes && !line_truncated {
                let remaining = max_line_bytes.saturating_sub(line_buf.len());
                if len > remaining {
                    line_buf.extend_from_slice(&available[..remaining]);
                    line_truncated = true;
                } else {
                    line_buf.extend_from_slice(available);
                }
            }
            buf.consume(len);
        }
    }

    if !line_buf.is_empty() {
        append_lossy_bounded_line(&mut out, &mut line_buf, false, max_total_bytes);
    }
    out
}

fn append_lossy_bounded_line(
    out: &mut String,
    line_buf: &mut Vec<u8>,
    with_newline: bool,
    max_total_bytes: usize,
) {
    if out.len() < max_total_bytes {
        let text = String::from_utf8_lossy(line_buf);
        let remaining = max_total_bytes - out.len();
        if text.len() <= remaining {
            out.push_str(&text);
        } else {
            let mut cut = remaining;
            while cut > 0 && !text.is_char_boundary(cut) {
                cut -= 1;
            }
            out.push_str(&text[..cut]);
        }
        if with_newline && out.len() < max_total_bytes {
            out.push('\n');
        }
    }
    line_buf.clear();
}

/// Convenience helper orchestrating `llama-bench` probing and `speedia_core::tuner::run_autotune`.
#[allow(clippy::too_many_arguments)]
pub fn run_autotune_with_engine<F>(
    paths: &SpeediaPaths,
    explicit_bench_or_server_bin: Option<&Path>,
    hardware: &HardwareFingerprint,
    model: &ModelInfo,
    supported_server_flags: Option<&SupportedFlags>,
    options: TunerOptions,
    cancel_flag: Arc<AtomicBool>,
    on_progress: F,
) -> Result<TunerOutcome, EngineError>
where
    F: FnMut(TunerProgressEvent),
{
    run_autotune_with_engine_and_io_lock(
        paths,
        explicit_bench_or_server_bin,
        hardware,
        model,
        supported_server_flags,
        options,
        cancel_flag,
        None,
        on_progress,
    )
}

/// Orchestrates `llama-bench` probing and `run_autotune_with_io_lock` while synchronizing every
/// cache/checkpoint disk operation against `bench_io_lock` (never held across `llama-bench` runs).
#[allow(clippy::too_many_arguments)]
pub fn run_autotune_with_engine_and_io_lock<F>(
    paths: &SpeediaPaths,
    explicit_bench_or_server_bin: Option<&Path>,
    hardware: &HardwareFingerprint,
    model: &ModelInfo,
    supported_server_flags: Option<&SupportedFlags>,
    options: TunerOptions,
    cancel_flag: Arc<AtomicBool>,
    bench_io_lock: Option<&Mutex<()>>,
    on_progress: F,
) -> Result<TunerOutcome, EngineError>
where
    F: FnMut(TunerProgressEvent),
{
    paths.ensure_dirs()?;
    let _instance_lock = InstanceLock::try_acquire(&paths.config_dir)
        .map_err(|err| EngineError::Runtime(err.to_string()))?;
    let bench_bin = resolve_approved_bench_binary(paths, explicit_bench_or_server_bin)?;
    let probe = probe_llama_bench_approved_with_cancel(&bench_bin, Some(cancel_flag.as_ref()))?;
    let driver = LlamaBenchDriver::new(bench_bin, probe.capabilities.clone(), cancel_flag);
    let input = TunerInput {
        hardware,
        model,
        supported_server_flags,
        engine_version: probe.capabilities.version.as_deref(),
        binary_path: &probe.binary_path,
        options,
        cache_path: Some(paths.bench_cache_path()),
        checkpoint_path: Some(paths.tuner_checkpoint_path()),
    };

    run_autotune_with_io_lock(&input, &driver, bench_io_lock, on_progress).map_err(
        |err| match err {
            CoreError::Validation(msg)
                if msg.contains("timed out")
                    || msg.contains("time budget exhausted")
                    || msg.contains("could not fit in memory") =>
            {
                EngineError::Runtime(msg)
            }
            CoreError::Validation(msg) | CoreError::Gguf(msg) => EngineError::InvalidConfig(msg),
            other => EngineError::Runtime(other.to_string()),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::download::{
        EngineBackend, INSTALLED_ENGINES_SCHEMA_V1, InstalledEngineEntry, InstalledEngineManifest,
        save_installed_manifest,
    };

    #[test]
    fn resolve_bench_binary_blocks_unaccepted_managed_install() {
        let root =
            std::env::temp_dir().join(format!("speedia_bench_accept_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        paths.ensure_dirs().expect("ensure dirs");

        let install_dir = paths.engines_dir.join("b13091-vulkan");
        std::fs::create_dir_all(&install_dir).expect("create install dir");
        let server = install_dir.join(if cfg!(target_os = "windows") {
            "llama-server.exe"
        } else {
            "llama-server"
        });
        let bench = install_dir.join(bench_exe_name());
        std::fs::write(&server, b"srv").expect("write server");
        std::fs::write(&bench, b"bench").expect("write bench");

        let manifest = InstalledEngineManifest {
            schema: INSTALLED_ENGINES_SCHEMA_V1.to_owned(),
            entries: vec![InstalledEngineEntry {
                id: "managed:b13091-vulkan".to_owned(),
                tag: "b13091".to_owned(),
                backend: EngineBackend::Vulkan,
                backend_detail: "vulkan".to_owned(),
                asset_name: "llama-b13091-bin-win-vulkan-x64.zip".to_owned(),
                install_dir,
                binary_path: server,
                sha256: "0".repeat(64),
                sha256_verified: true,
                companion_asset_name: None,
                companion_sha256: None,
                size_bytes: 3,
                accepted_by_user: false,
                installed_at_unix: 1,
            }],
        };
        save_installed_manifest(&paths, &manifest).expect("save manifest");

        let err = resolve_bench_binary(&paths, Some(&bench)).expect_err("must require acceptance");
        assert!(matches!(err, EngineError::NotAccepted { .. }));

        crate::download::accept_installed_engine(&paths, "managed:b13091-vulkan").expect("accept");
        let ok = resolve_bench_binary(&paths, Some(&bench)).expect("accepted bench resolves");
        assert_eq!(
            std::fs::canonicalize(&ok).expect("canon ok"),
            std::fs::canonicalize(&bench).expect("canon bench")
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn read_pipe_all_survives_non_utf8_bytes_and_enforces_bounds() {
        let mut payload = Vec::new();
        payload.extend_from_slice(b"gpu: AMD M\xA0ximo \xFF\xFE device\n");
        payload.extend_from_slice(b"[{\"avg_ts\": 42.5}]\n");

        let captured = read_pipe_all(Some(std::io::Cursor::new(payload)));
        assert!(
            captured.contains("[{\"avg_ts\": 42.5}]"),
            "non-UTF-8 line prematurely terminated pipe reader: {captured:?}"
        );
        assert!(captured.contains('\u{FFFD}'));

        // Verify per-line cap, total cap, and full draining to EOF so child pipes never break.
        let mut huge = Vec::new();
        huge.extend_from_slice(&vec![b'X'; 400]);
        huge.push(b'\n');
        huge.extend_from_slice(&vec![b'Y'; 400]);
        huge.push(b'\n');
        let mut cursor = std::io::Cursor::new(huge.clone());
        let bounded = read_pipe_bounded(Some(&mut cursor), 64, 100);
        assert!(bounded.len() <= 100);
        assert_eq!(
            cursor.position() as usize,
            huge.len(),
            "bounded reader must still drain pipe to EOF"
        );
    }

    #[test]
    fn run_bench_does_not_panic_on_huge_remaining_budget() {
        let root =
            std::env::temp_dir().join(format!("speedia_bench_budget_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        paths.ensure_dirs().expect("ensure dirs");

        let custom_bench = root.join(bench_exe_name());
        std::fs::write(&custom_bench, b"dummy").expect("write dummy bench");
        let approved = ApprovedEngineBinary::verify(&paths, &custom_bench).expect("approve");
        let driver = LlamaBenchDriver::new(
            approved,
            BenchCapabilities::default(),
            Arc::new(AtomicBool::new(true)),
        );
        let params = BenchRunParams {
            model_path: "model.gguf".to_owned(),
            threads: Some(4),
            gpu_layers: Some(0),
            batch_size: Some(512),
            ubatch_size: Some(512),
            flash_attn: None,
            cache_type_k: None,
            cache_type_v: None,
            no_mmap: false,
            mlock: false,
            no_op_offload: false,
            cpu_moe: false,
            n_cpu_moe: None,
            fallback_cpu_moe_layers: None,
            override_tensors: Vec::new(),
            n_prompt: 128,
            n_gen: 32,
            n_depth: 0,
            repetitions: 1,
        };

        let result = driver.run_bench(&params, Duration::MAX);
        let _ = std::fs::remove_dir_all(&root);
        assert!(matches!(result, Err(BenchFailureKind::Cancelled)));
    }

    fn sample_hardware_for_cache_tests(
        power: speedia_core::hardware::PowerState,
    ) -> HardwareFingerprint {
        use speedia_core::hardware::{CpuInfo, Detected, HARDWARE_SCHEMA_V1, OsInfo, RamInfo};
        HardwareFingerprint {
            schema: HARDWARE_SCHEMA_V1.to_owned(),
            cpu: CpuInfo {
                model: Detected::known("Test CPU".to_owned()),
                arch: "x86_64".to_owned(),
                physical_cores: Detected::known(6),
                logical_cores: Detected::known(12),
                instruction_sets: vec!["avx2".to_owned()],
            },
            ram: RamInfo {
                total_bytes: Detected::known(32 * 1024 * 1024 * 1024),
                available_bytes: Detected::known(24 * 1024 * 1024 * 1024),
                speed_mts: Detected::known(3200),
                channels: Detected::known(2),
                memory_type: Detected::known("DDR4".to_owned()),
                module_count: Detected::known(2),
            },
            gpus: Vec::new(),
            gpu_detection_note: None,
            gpu_detection_note_code: None,
            os: OsInfo {
                family: "windows".to_owned(),
                name: Detected::known("Windows 11".to_owned()),
                version: Detected::known("26300".to_owned()),
            },
            power: Detected::known(power),
        }
    }

    fn sample_model_for_cache_tests(path: &str) -> ModelInfo {
        use speedia_core::gguf::{GgufMetadata, MODEL_SCHEMA_V1, QuantizationType};
        ModelInfo {
            schema: MODEL_SCHEMA_V1.to_owned(),
            path: path.to_owned(),
            file_size_bytes: 12 * 1024 * 1024 * 1024,
            fast_hash: "deadbeef1234567890".to_owned(),
            metadata: GgufMetadata {
                version: 3,
                tensor_count: 200,
                metadata_kv_count: 32,
                architecture: "gpt-oss".to_owned(),
                name: Some("gpt-oss-20b".to_owned()),
                size_label: Some("32x2.4B".to_owned()),
                general_type: Some("model".to_owned()),
                file_type: Some(15),
                quantization: QuantizationType::Q4KM,
                quantization_version: Some(2),
                n_layer: 24,
                n_embd: 2880,
                n_head: 64,
                n_head_kv: 8,
                key_length: Some(64),
                value_length: Some(64),
                context_length: 131072,
                sliding_window: Some(128),
                expert_count: Some(32),
                expert_used_count: Some(4),
                split_no: None,
                split_count: None,
            },
            split_files_found: None,
            split_files_missing: None,
        }
    }

    fn build_cached_report_fixture(
        key: &BenchCacheKey,
        hw: &HardwareFingerprint,
        cached_model: &ModelInfo,
        gpu_layers: Option<u32>,
    ) -> TunerReport {
        use speedia_core::engine_config::EngineConfig;
        use speedia_core::tuner::{TUNER_REPORT_SCHEMA_V2, generate_three_profiles};

        let mut fast_cfg = EngineConfig::new(cached_model.path.clone());
        fast_cfg.host = "127.0.0.1".to_owned();
        fast_cfg.port = 8080;
        fast_cfg.threads = Some(6);
        fast_cfg.gpu_layers = gpu_layers;
        fast_cfg.batch_size = Some(2048);
        fast_cfg.ubatch_size = Some(512);

        let best_meas = BenchMeasurement {
            pp_tokens_per_sec: 81.2,
            tg_tokens_per_sec: 13.7,
            pp_samples: vec![81.2],
            tg_samples: vec![13.7],
            repetitions: 3,
            n_prompt: 512,
            n_gen: 128,
            warmup_discarded: true,
            elapsed_ms: 1000,
            throttling_detected: false,
            build_number: Some(13091),
            build_commit: Some("7c02357ab".to_owned()),
            backends: Some("vulkan".to_owned()),
        };

        let profiles = generate_three_profiles(
            hw,
            cached_model,
            None,
            Some(key.engine_version.as_str()),
            &fast_cfg,
            &best_meas,
            &[],
        );

        TunerReport {
            schema: TUNER_REPORT_SCHEMA_V2.to_owned(),
            cache_key: key.clone(),
            cache_key_digest: key.digest(),
            from_cache: false,
            completed: true,
            budget_exhausted: false,
            steps_done: None,
            steps_total: None,
            saved_to_cache: true,
            selected_goal: OptimizationGoal::Fast,
            model_name: "gpt-oss-20b".to_owned(),
            quantization: cached_model.metadata.quantization.display_name(),
            engine_version: Some(key.engine_version.clone()),
            power_state: hw.power.as_option().copied(),
            extended_thermal_test: true,
            throttling_detected: false,
            elapsed_ms: 1000,
            defaults_config: None,
            defaults_pp_tps: None,
            defaults_tg_tps: None,
            baseline_config: fast_cfg.clone(),
            baseline_pp_tps: 81.8,
            baseline_tg_tps: 11.2,
            chosen_config: fast_cfg,
            chosen_pp_tps: 81.2,
            chosen_tg_tps: 13.7,
            tg_improvement_percent: 22.8,
            pp_improvement_percent: -0.8,
            tg_delta_vs_defaults_percent: None,
            pp_delta_vs_defaults_percent: None,
            tg_delta_vs_heuristic_percent: 22.8,
            pp_delta_vs_heuristic_percent: -0.8,
            defaults_were_already_best: false,
            heuristic_was_already_best: false,
            profiles,
            trials: Vec::new(),
            alternatives: Vec::new(),
            warnings: Vec::new(),
        }
    }

    #[test]
    fn bench_cache_identity_prefers_llama_bench_over_server_probe() {
        let bench_probe = BenchBinaryProbe {
            binary_path: PathBuf::from("llama-bench"),
            capabilities: BenchCapabilities {
                version: Some("13091 (bench)".to_owned()),
                backends: vec!["Vulkan".to_owned()],
                ..BenchCapabilities::default()
            },
        };
        let server_probe = EngineProbeResult {
            binary_path: PathBuf::from("llama-server"),
            version: Some("99999 (srv)".to_owned()),
            backends: vec!["cpu".to_owned()],
            ..EngineProbeResult::default()
        };

        let preferred = BenchCacheIdentity::from_probes(Some(&bench_probe), Some(&server_probe));
        assert_eq!(preferred.engine_version.as_deref(), Some("13091 (bench)"));
        assert_eq!(preferred.engine_backends, vec!["Vulkan".to_owned()]);

        let fallback = BenchCacheIdentity::from_probes(None, Some(&server_probe));
        assert_eq!(fallback.engine_version.as_deref(), Some("99999 (srv)"));
        assert_eq!(fallback.engine_backends, vec!["cpu".to_owned()]);
    }

    #[test]
    fn resolve_builtin_profiles_with_cache_hydrates_and_overrides_model_path_and_endpoint() {
        use speedia_core::hardware::PowerState;
        let root =
            std::env::temp_dir().join(format!("speedia_engine_hydrate_hit_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        paths.ensure_dirs().expect("ensure dirs");

        let hw = sample_hardware_for_cache_tests(PowerState::Ac);
        let cached_model = sample_model_for_cache_tests(r"C:\OldLocation\gpt-oss-20b.gguf");
        let current_model = sample_model_for_cache_tests(r"D:\CurrentLocation\gpt-oss-20b.gguf");
        let identity = BenchCacheIdentity {
            engine_version: Some("1.1.1-dev (build 13091, commit 7c02357ab)".to_owned()),
            engine_backends: vec!["Vulkan".to_owned()],
        };
        let workload = BenchWorkload {
            n_prompt: 512,
            n_gen: 128,
            repetitions: 3,
            extended_for_throttling: true,
        };
        let cache_key = BenchCacheKey::build_full(
            &cached_model,
            identity.engine_version.as_deref(),
            &identity.engine_backends,
            &hw,
            false,
            Some(OptimizationGoal::Fast),
            Some(&workload),
        );
        let report = build_cached_report_fixture(&cache_key, &hw, &cached_model, Some(0));
        let mut store = BenchCacheStore::new();
        store.upsert(cache_key, report);
        store
            .save_to_path(&paths.bench_cache_path())
            .expect("save cache");

        let resolution = resolve_builtin_profiles_with_cache(&BuiltinProfileResolutionRequest {
            paths: &paths,
            hardware: &hw,
            model: Some(&current_model),
            supported_flags: None,
            cache_identity: &identity,
            host: "127.0.0.1",
            port: 9091,
            allow_kv_quality_loss: false,
            bench_io_lock: None,
        });

        assert!(resolution.cache_warning.is_none());
        assert_eq!(
            resolution.source_for_goal(OptimizationGoal::Fast),
            BuiltinProfileSource::Cache
        );
        assert_eq!(
            resolution.source_for_goal(OptimizationGoal::LongContext),
            BuiltinProfileSource::Cache
        );

        let fast = resolution
            .profiles
            .iter()
            .find(|r| r.profile.goal == OptimizationGoal::Fast)
            .expect("fast profile");
        assert_eq!(fast.profile.config.gpu_layers, Some(0));
        assert_eq!(fast.profile.config.model_path, current_model.path);
        assert_eq!(fast.profile.config.host, "127.0.0.1");
        assert_eq!(fast.profile.config.port, 9091);
        assert!(fast.profile.bench_result.is_some());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_builtin_profiles_with_cache_falls_back_to_heuristic_on_mismatch() {
        use speedia_core::hardware::PowerState;
        let root = std::env::temp_dir().join(format!(
            "speedia_engine_hydrate_miss_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        paths.ensure_dirs().expect("ensure dirs");

        let hw_ac = sample_hardware_for_cache_tests(PowerState::Ac);
        let hw_battery = sample_hardware_for_cache_tests(PowerState::Battery);
        let model = sample_model_for_cache_tests(r"C:\Modelos\gpt-oss-20b.gguf");
        let ac_identity = BenchCacheIdentity {
            engine_version: Some("1.1.1-dev (build 13091)".to_owned()),
            engine_backends: vec!["vulkan".to_owned()],
        };
        let cache_key = BenchCacheKey::build_full(
            &model,
            ac_identity.engine_version.as_deref(),
            &ac_identity.engine_backends,
            &hw_ac,
            false,
            Some(OptimizationGoal::Fast),
            None,
        );
        let mut store = BenchCacheStore::new();
        store.upsert(
            cache_key.clone(),
            build_cached_report_fixture(&cache_key, &hw_ac, &model, Some(0)),
        );
        store
            .save_to_path(&paths.bench_cache_path())
            .expect("save cache");

        let heuristic_expected =
            resolve_builtin_profiles(&hw_battery, Some(&model), None, "127.0.0.1", 8095);

        // 1. Power-state mismatch (Battery vs cached AC) must fall back to heuristics.
        let power_miss = resolve_builtin_profiles_with_cache(&BuiltinProfileResolutionRequest {
            paths: &paths,
            hardware: &hw_battery,
            model: Some(&model),
            supported_flags: None,
            cache_identity: &ac_identity,
            host: "127.0.0.1",
            port: 8095,
            allow_kv_quality_loss: false,
            bench_io_lock: None,
        });
        assert_eq!(
            power_miss.source_for_goal(OptimizationGoal::Fast),
            BuiltinProfileSource::Heuristic
        );
        assert!(power_miss.cached_report.is_none());
        assert_eq!(power_miss.profiles, heuristic_expected);

        // 2. Engine version mismatch must fall back to heuristics.
        let version_identity = BenchCacheIdentity {
            engine_version: Some("1.2.0 (build 99999)".to_owned()),
            engine_backends: vec!["vulkan".to_owned()],
        };
        let version_miss = resolve_builtin_profiles_with_cache(&BuiltinProfileResolutionRequest {
            paths: &paths,
            hardware: &hw_ac,
            model: Some(&model),
            supported_flags: None,
            cache_identity: &version_identity,
            host: "127.0.0.1",
            port: 8095,
            allow_kv_quality_loss: false,
            bench_io_lock: None,
        });
        assert_eq!(
            version_miss.source_for_goal(OptimizationGoal::Fast),
            BuiltinProfileSource::Heuristic
        );
        assert!(version_miss.profiles[0].profile.bench_result.is_none());

        // 3. Backend mismatch (cpu vs cached vulkan) must fall back to heuristics.
        let backend_identity = BenchCacheIdentity {
            engine_version: ac_identity.engine_version.clone(),
            engine_backends: vec!["cpu".to_owned()],
        };
        let backend_miss = resolve_builtin_profiles_with_cache(&BuiltinProfileResolutionRequest {
            paths: &paths,
            hardware: &hw_ac,
            model: Some(&model),
            supported_flags: None,
            cache_identity: &backend_identity,
            host: "127.0.0.1",
            port: 8095,
            allow_kv_quality_loss: false,
            bench_io_lock: None,
        });
        assert_eq!(
            backend_miss.source_for_goal(OptimizationGoal::Fast),
            BuiltinProfileSource::Heuristic
        );

        // 4. KV-loss option mismatch (cached allow_kv_quality_loss=true vs query false) must fall back.
        let kv_loss_key = BenchCacheKey::build_full(
            &model,
            version_identity.engine_version.as_deref(),
            &version_identity.engine_backends,
            &hw_ac,
            true,
            Some(OptimizationGoal::Fast),
            None,
        );
        store.upsert(
            kv_loss_key.clone(),
            build_cached_report_fixture(&kv_loss_key, &hw_ac, &model, Some(0)),
        );
        store
            .save_to_path(&paths.bench_cache_path())
            .expect("save kv_loss cache");
        let kv_miss = resolve_builtin_profiles_with_cache(&BuiltinProfileResolutionRequest {
            paths: &paths,
            hardware: &hw_ac,
            model: Some(&model),
            supported_flags: None,
            cache_identity: &version_identity,
            host: "127.0.0.1",
            port: 8095,
            allow_kv_quality_loss: false,
            bench_io_lock: None,
        });
        assert_eq!(
            kv_miss.source_for_goal(OptimizationGoal::Fast),
            BuiltinProfileSource::Heuristic
        );

        // 5. E6-03 / D19: profile hydration for launching MUST NOT use a complete battery cache
        //    entry when the host is currently on AC power.
        let mut battery_only_store = BenchCacheStore::new();
        let mut hw_battery = hw_ac.clone();
        hw_battery.power =
            speedia_core::hardware::Detected::known(speedia_core::hardware::PowerState::Battery);
        let battery_key = BenchCacheKey::build_full(
            &model,
            version_identity.engine_version.as_deref(),
            &version_identity.engine_backends,
            &hw_battery,
            false,
            Some(OptimizationGoal::Fast),
            None,
        );
        battery_only_store.upsert(
            battery_key.clone(),
            build_cached_report_fixture(&battery_key, &hw_battery, &model, Some(0)),
        );
        battery_only_store
            .save_to_path(&paths.bench_cache_path())
            .expect("save battery-only cache");
        let power_mismatch =
            resolve_builtin_profiles_with_cache(&BuiltinProfileResolutionRequest {
                paths: &paths,
                hardware: &hw_ac,
                model: Some(&model),
                supported_flags: None,
                cache_identity: &version_identity,
                host: "127.0.0.1",
                port: 8095,
                allow_kv_quality_loss: false,
                bench_io_lock: None,
            });
        assert!(
            power_mismatch.hydrated_goals.is_empty(),
            "D19: profile hydration on AC must never silently apply a battery-tuned cache entry"
        );
        assert_eq!(
            power_mismatch.source_for_goal(OptimizationGoal::Fast),
            BuiltinProfileSource::Heuristic
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
