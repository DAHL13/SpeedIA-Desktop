//! Hardened HTTP/1.1 + SSE local web panel server built on `hyper` (Decisions D21–D30).

use std::collections::{HashMap, HashSet, VecDeque};
use std::convert::Infallible;
use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http::{HeaderValue, Method, Request, Response, StatusCode, header};
use http_body::{Body, Frame};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use speedia_core::hardware::Detected;
use speedia_core::profile::builtin_goal_for_id;
use speedia_core::restore::SafetyWarning;
use speedia_core::telemetry::HardwareTelemetrySample;
use speedia_engine::{
    EngineKind, EngineRuntimeSnapshot, EngineSettings, EngineStatus, LogEntry, TelemetrySample,
    TelemetrySnapshot,
};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, broadcast, mpsc, watch};
use tokio::time::Sleep;

use crate::web_panel::assets::lookup_embedded_asset;
use crate::web_panel::dto::{
    WebErrorBody, WebLogsResponse, WebModelEntry, WebModelsResponse, WebProfileEntry,
    WebProfileSpeedSource, WebProfilesResponse, WebSessionResponse, WebStartEngineRequest,
    WebStatusResponse,
};
use crate::web_panel::security::{
    AuthRateLimiter, DEFAULT_BODY_READ_TIMEOUT, DEFAULT_HEADER_READ_TIMEOUT, DEFAULT_WRITE_TIMEOUT,
    MAX_ACTIVE_SESSIONS, MAX_BODY_BYTES, MAX_CONCURRENT_CONNECTIONS,
    MAX_COOKIE_FAILURES_PER_MINUTE, MAX_HEADER_BYTES, MAX_HEADERS_COUNT, MAX_SSE_CLIENTS,
    MAX_SSE_EVENT_BYTES, SESSION_ABSOLUTE_TTL, SecretToken, SessionCookiePresence,
    WEB_PANEL_BIND_HOST, WEB_PANEL_CSP, apply_chat_proxy_security_headers, apply_security_headers,
    collect_redaction_roots_with_settings, derive_opaque_id, extract_query_token,
    extract_safe_next_redirect, format_clear_session_set_cookie, format_session_set_cookie,
    inspect_session_cookie, is_valid_opaque_id, query_has_token_param, redact_local_paths,
    validate_bind_host, validate_chat_proxy_mutating_headers, validate_fetch_site_before_auth,
    validate_host_header, validate_json_content_type, validate_mutating_headers,
    validate_same_origin_fetch_site,
};
use crate::{
    AppEngineState, WebPanelLaunchError, build_app_info, build_profile_catalog_for_state,
    launch_with_profile_for_web_panel, lifecycle_options_from_settings, scan_models_for_state,
    validate_ipc_local_path,
};

const MAX_WEB_LOG_LINES: usize = 200;
const MAX_WEB_LOG_LINE_BYTES: usize = 4 * 1024;
const MAX_WEB_LOGS_TOTAL_BYTES: usize = 256 * 1024;
const WEB_LOG_TRUNCATION_SUFFIX: &str = "… [truncated]";
const MAX_CONCURRENT_503_REJECTS: usize = 16;
const MAX_SSE_CONSECUTIVE_FULL_DROPS: u8 = 3;
const SSE_CHANNEL_CAPACITY: usize = 32;
const SSE_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);
const RUNTIME_SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(500);
const MAX_CHAT_PROXY_STREAMS: usize = 4;
const MAX_CHAT_PROXY_REQUEST_BYTES: usize = 4 * 1024 * 1024;
const MAX_CHAT_PROXY_JSON_REDACT_BYTES: usize = 1024 * 1024;
const MAX_CHAT_PROXY_HTML_BYTES: usize = 4 * 1024 * 1024;

/// Runtime configuration for launching [`WebPanelServer`].
#[derive(Debug, Clone)]
pub struct WebPanelConfig {
    pub bind_host: String,
    pub port: Option<u16>,
    pub header_read_timeout: Duration,
    pub body_read_timeout: Duration,
    pub write_timeout: Duration,
    pub max_concurrent_connections: usize,
    pub auth_max_failures: usize,
    pub auth_window: Duration,
    pub auth_lockout: Duration,
    pub session_ttl: Duration,
}

impl Default for WebPanelConfig {
    fn default() -> Self {
        Self {
            bind_host: WEB_PANEL_BIND_HOST.to_owned(),
            port: None,
            header_read_timeout: DEFAULT_HEADER_READ_TIMEOUT,
            body_read_timeout: DEFAULT_BODY_READ_TIMEOUT,
            write_timeout: DEFAULT_WRITE_TIMEOUT,
            max_concurrent_connections: MAX_CONCURRENT_CONNECTIONS,
            auth_max_failures: crate::web_panel::security::MAX_AUTH_FAILURES_PER_MINUTE,
            auth_window: crate::web_panel::security::AUTH_FAILURE_WINDOW,
            auth_lockout: crate::web_panel::security::AUTH_LOCKOUT_DURATION,
            session_ttl: SESSION_ABSOLUTE_TTL,
        }
    }
}

/// Authenticated browser session stored purely in memory (never persisted to disk).
#[derive(Clone)]
struct WebSession {
    id: SecretToken,
    csrf_token: SecretToken,
    expires_at: Instant,
    revoked_tx: Arc<watch::Sender<bool>>,
}

/// In-memory opaque identifier maps ensuring file paths never cross the HTTP boundary (Decision D23).
pub(crate) struct OpaqueIdRegistry {
    secret: SecretToken,
    model_id_to_path: HashMap<String, PathBuf>,
    path_to_model_id: HashMap<String, String>,
    profile_id_to_real: HashMap<String, String>,
    real_to_profile_id: HashMap<String, String>,
}

impl OpaqueIdRegistry {
    fn new() -> Result<Self, String> {
        Ok(Self {
            secret: SecretToken::generate()?,
            model_id_to_path: HashMap::new(),
            path_to_model_id: HashMap::new(),
            profile_id_to_real: HashMap::new(),
            real_to_profile_id: HashMap::new(),
        })
    }

    fn register_model(&mut self, path: &Path) -> String {
        let key = normalize_path_key(path);
        if let Some(existing) = self.path_to_model_id.get(&key) {
            return existing.clone();
        }
        let id = derive_opaque_id('m', self.secret.raw_bytes(), "model", &key);
        self.model_id_to_path.insert(id.clone(), path.to_path_buf());
        self.path_to_model_id.insert(key, id.clone());
        id
    }

    fn lookup_model_id(&self, path: &Path) -> Option<String> {
        let key = normalize_path_key(path);
        self.path_to_model_id.get(&key).cloned()
    }

    fn lookup_model_path(&self, opaque_id: &str) -> Option<PathBuf> {
        self.model_id_to_path.get(opaque_id).cloned()
    }

    fn retain_models(&mut self, valid_keys: &HashSet<String>) {
        let stale_keys: Vec<String> = self
            .path_to_model_id
            .keys()
            .filter(|k| !valid_keys.contains(*k))
            .cloned()
            .collect();
        for key in stale_keys {
            if let Some(id) = self.path_to_model_id.remove(&key) {
                self.model_id_to_path.remove(&id);
            }
        }
    }

    fn register_profile(&mut self, real_id: &str) -> String {
        if let Some(existing) = self.real_to_profile_id.get(real_id) {
            return existing.clone();
        }
        let id = derive_opaque_id('p', self.secret.raw_bytes(), "profile", real_id);
        self.profile_id_to_real
            .insert(id.clone(), real_id.to_owned());
        self.real_to_profile_id
            .insert(real_id.to_owned(), id.clone());
        id
    }

    fn lookup_profile_real_id(&self, opaque_id: &str) -> Option<String> {
        self.profile_id_to_real.get(opaque_id).cloned()
    }

    fn retain_profiles(&mut self, valid_real_ids: &HashSet<String>) {
        let stale_real: Vec<String> = self
            .real_to_profile_id
            .keys()
            .filter(|k| !valid_real_ids.contains(*k))
            .cloned()
            .collect();
        for real_id in stale_real {
            if let Some(id) = self.real_to_profile_id.remove(&real_id) {
                self.profile_id_to_real.remove(&id);
            }
        }
    }

    fn reset(&mut self) -> Result<(), String> {
        self.secret = SecretToken::generate()?;
        self.model_id_to_path.clear();
        self.path_to_model_id.clear();
        self.profile_id_to_real.clear();
        self.real_to_profile_id.clear();
        Ok(())
    }
}

fn normalize_path_key(path: &Path) -> String {
    let raw = path.to_string_lossy();
    if cfg!(windows) {
        raw.replace('/', "\\").to_ascii_lowercase()
    } else {
        raw.into_owned()
    }
}

/// Sanitized SSE event broadcast to active authenticated clients.
#[derive(Debug, Clone)]
pub(crate) struct SseBroadcastEvent {
    pub event_name: &'static str,
    pub json_data: String,
}

struct SessionStore {
    access_token: Option<SecretToken>,
    sessions: VecDeque<WebSession>,
    handshake_rate_limiter: AuthRateLimiter,
    cookie_rate_limiter: AuthRateLimiter,
    session_ttl: Duration,
}

impl SessionStore {
    fn new(
        access_token: SecretToken,
        max_failures: usize,
        window: Duration,
        lockout: Duration,
        session_ttl: Duration,
    ) -> Self {
        Self {
            access_token: Some(access_token),
            sessions: VecDeque::new(),
            handshake_rate_limiter: AuthRateLimiter::new(max_failures, window, lockout),
            cookie_rate_limiter: AuthRateLimiter::new(
                max_failures.max(MAX_COOKIE_FAILURES_PER_MINUTE),
                window,
                lockout,
            ),
            session_ttl,
        }
    }

    fn purge_expired(&mut self, now: Instant) {
        let mut idx = 0;
        while idx < self.sessions.len() {
            if now >= self.sessions[idx].expires_at {
                if let Some(expired) = self.sessions.remove(idx) {
                    let _ = expired.revoked_tx.send(true);
                }
            } else {
                idx += 1;
            }
        }
    }

    fn find_session(&mut self, cookie_val: &str, now: Instant) -> Option<WebSession> {
        self.purge_expired(now);
        // Scan every active session using constant-time equality so session lookup never short-circuits.
        let mut matched: Option<WebSession> = None;
        for sess in &self.sessions {
            if sess.id.ct_matches(cookie_val) {
                matched = Some(sess.clone());
            }
        }
        matched
    }

    fn issue_session(&mut self, now: Instant) -> Result<WebSession, String> {
        self.purge_expired(now);
        let (revoked_tx, _) = watch::channel(false);
        let expires_at = now
            .checked_add(self.session_ttl)
            .unwrap_or_else(|| now + SESSION_ABSOLUTE_TTL);
        let session = WebSession {
            id: SecretToken::generate()?,
            csrf_token: SecretToken::generate()?,
            expires_at,
            revoked_tx: Arc::new(revoked_tx),
        };
        while self.sessions.len() >= MAX_ACTIVE_SESSIONS {
            if let Some(evicted) = self.sessions.pop_front() {
                let _ = evicted.revoked_tx.send(true);
            }
        }
        self.sessions.push_back(session.clone());
        Ok(session)
    }

    fn generate_access_token(&mut self) -> Result<SecretToken, String> {
        let next = SecretToken::generate()?;
        self.access_token = Some(next.clone());
        Ok(next)
    }

    fn rotate(&mut self) -> Result<SecretToken, String> {
        let next = SecretToken::generate()?;
        self.access_token = Some(next.clone());
        for sess in self.sessions.drain(..) {
            let _ = sess.revoked_tx.send(true);
        }
        self.handshake_rate_limiter.reset();
        self.cookie_rate_limiter.reset();
        Ok(next)
    }
}

/// Shared runtime state held by the running HTTP server.
pub(crate) struct SharedServerState {
    pub app_state: AppEngineState,
    pub port: u16,
    pub body_read_timeout: Duration,
    redaction_roots: Mutex<Vec<PathBuf>>,
    sessions: Mutex<SessionStore>,
    opaque_ids: Mutex<OpaqueIdRegistry>,
    blocking_cancel: Arc<AtomicBool>,
    model_scan_gate: Arc<Semaphore>,
    chat_proxy_gate: Arc<Semaphore>,
    proxy_client: reqwest::Client,
    sse_clients: AtomicUsize,
    sse_tx: broadcast::Sender<SseBroadcastEvent>,
    generation_tx: watch::Sender<u64>,
}

impl SharedServerState {
    pub fn access_token_url(&self) -> Option<String> {
        let guard = lock_unpoisoned(&self.sessions);
        guard.access_token.as_ref().map(|token| {
            format!(
                "http://{}:{}/?t={}",
                WEB_PANEL_BIND_HOST,
                self.port,
                token.expose_secret()
            )
        })
    }

    pub fn generate_access_link(&self) -> Result<String, String> {
        let mut guard = lock_unpoisoned(&self.sessions);
        let token = guard.generate_access_token()?;
        Ok(format!(
            "http://{}:{}/?t={}",
            WEB_PANEL_BIND_HOST,
            self.port,
            token.expose_secret()
        ))
    }

    pub fn generate_chat_link(&self) -> Result<String, String> {
        let mut guard = lock_unpoisoned(&self.sessions);
        let token = guard.generate_access_token()?;
        Ok(format!(
            "http://{}:{}/?t={}&next=chat",
            WEB_PANEL_BIND_HOST,
            self.port,
            token.expose_secret()
        ))
    }

    pub fn active_session_count(&self) -> usize {
        let mut guard = lock_unpoisoned(&self.sessions);
        guard.purge_expired(Instant::now());
        guard.sessions.len()
    }

    pub fn sse_client_count(&self) -> usize {
        self.sse_clients.load(Ordering::SeqCst)
    }

    pub fn rotate_token(&self) -> Result<String, String> {
        let next_url = {
            let mut guard = lock_unpoisoned(&self.sessions);
            let next_token = guard.rotate()?;
            format!(
                "http://{}:{}/?t={}",
                WEB_PANEL_BIND_HOST,
                self.port,
                next_token.expose_secret()
            )
        };
        // Rotate opaque ID secret and purge prior ID mappings alongside session rotation (H4-08).
        lock_unpoisoned(&self.opaque_ids).reset()?;
        // Disconnect all live SSE streams immediately when rotating the token (Decision D29).
        let next_gen = self.generation_tx.borrow().wrapping_add(1);
        let _ = self.generation_tx.send(next_gen);
        Ok(next_url)
    }

    pub fn broadcast_event(&self, event_name: &'static str, json_data: String) {
        if self.sse_clients.load(Ordering::SeqCst) == 0 {
            return;
        }
        if json_data.len() > MAX_SSE_EVENT_BYTES {
            return;
        }
        let _ = self.sse_tx.send(SseBroadcastEvent {
            event_name,
            json_data,
        });
    }

    pub fn refresh_redaction_roots(&self, settings: &EngineSettings) {
        let roots = collect_redaction_roots_with_settings(&self.app_state.paths, settings);
        *lock_unpoisoned(&self.redaction_roots) = roots;
    }

    pub fn sanitize_text(&self, text: &str) -> String {
        let roots = lock_unpoisoned(&self.redaction_roots);
        redact_local_paths(text, &roots)
    }

    fn sanitize_detected<T: Clone>(&self, val: &Detected<T>) -> Detected<T> {
        match val {
            Detected::Known { value } => Detected::Known {
                value: value.clone(),
            },
            Detected::Unknown { reason } => Detected::Unknown {
                reason: self.sanitize_text(reason),
            },
        }
    }

    fn sanitize_engine_status(&self, status: &EngineStatus) -> EngineStatus {
        match status {
            EngineStatus::Unhealthy { reason } => EngineStatus::Unhealthy {
                reason: self.sanitize_text(reason),
            },
            EngineStatus::Failed { reason } => EngineStatus::Failed {
                reason: self.sanitize_text(reason),
            },
            other => other.clone(),
        }
    }

    pub fn sanitize_telemetry_sample(&self, sample: &TelemetrySample) -> TelemetrySample {
        TelemetrySample {
            timestamp_unix_ms: sample.timestamp_unix_ms,
            engine_status: self.sanitize_engine_status(&sample.engine_status),
            engine_pid: sample.engine_pid,
            system_cpu_percent: self.sanitize_detected(&sample.system_cpu_percent),
            system_ram_used_bytes: self.sanitize_detected(&sample.system_ram_used_bytes),
            system_ram_total_bytes: self.sanitize_detected(&sample.system_ram_total_bytes),
            engine_cpu_percent: sample.engine_cpu_percent,
            engine_ram_bytes: sample.engine_ram_bytes,
            tokens_per_sec: self.sanitize_detected(&sample.tokens_per_sec),
            prompt_tokens_per_sec: self.sanitize_detected(&sample.prompt_tokens_per_sec),
            tokens_unavailable_code: sample.tokens_unavailable_code,
            requests_processing: sample.requests_processing,
            hardware: HardwareTelemetrySample {
                gpu_name: sample
                    .hardware
                    .gpu_name
                    .as_deref()
                    .map(|s| self.sanitize_text(s)),
                gpu_utilization_percent: self
                    .sanitize_detected(&sample.hardware.gpu_utilization_percent),
                gpu_utilization_unavailable_code: sample.hardware.gpu_utilization_unavailable_code,
                gpu_vram_used_bytes: self.sanitize_detected(&sample.hardware.gpu_vram_used_bytes),
                gpu_vram_total_bytes: self.sanitize_detected(&sample.hardware.gpu_vram_total_bytes),
                gpu_vram_unavailable_code: sample.hardware.gpu_vram_unavailable_code,
                gpu_temperature_celsius: self
                    .sanitize_detected(&sample.hardware.gpu_temperature_celsius),
                gpu_temperature_unavailable_code: sample.hardware.gpu_temperature_unavailable_code,
                system_temperature_celsius: self
                    .sanitize_detected(&sample.hardware.system_temperature_celsius),
                system_temperature_unavailable_code: sample
                    .hardware
                    .system_temperature_unavailable_code,
                gpu_source: sample
                    .hardware
                    .gpu_source
                    .as_deref()
                    .map(|s| self.sanitize_text(s)),
                temperature_source: sample
                    .hardware
                    .temperature_source
                    .as_deref()
                    .map(|s| self.sanitize_text(s)),
            },
        }
    }

    pub fn sanitize_telemetry_snapshot(&self, snap: &TelemetrySnapshot) -> TelemetrySnapshot {
        TelemetrySnapshot {
            sampling_active: snap.sampling_active,
            panel_visible: snap.panel_visible,
            engine_active: snap.engine_active,
            web_clients: snap.web_clients,
            sample_count: snap.sample_count,
            history: snap
                .history
                .iter()
                .map(|s| self.sanitize_telemetry_sample(s))
                .collect(),
            latest: snap
                .latest
                .as_ref()
                .map(|s| self.sanitize_telemetry_sample(s)),
        }
    }

    pub fn sanitize_log_entry(&self, entry: &LogEntry) -> LogEntry {
        let redacted = self.sanitize_text(&entry.line);
        LogEntry {
            seq: entry.seq,
            timestamp_unix_ms: entry.timestamp_unix_ms,
            stream: entry.stream,
            line: truncate_utf8_with_marker(&redacted, MAX_WEB_LOG_LINE_BYTES),
        }
    }

    pub fn sanitize_status(&self, snap: &EngineRuntimeSnapshot) -> WebStatusResponse {
        let active_model_name = match snap.engine_kind {
            EngineKind::Ollama => snap
                .active_model
                .as_deref()
                .map(|p| self.sanitize_text(&p.to_string_lossy())),
            EngineKind::LlamaCpp => snap
                .active_model
                .as_deref()
                .and_then(|p| p.file_stem().or_else(|| p.file_name()))
                .map(|s| s.to_string_lossy().into_owned()),
        };

        let preferred_engine_settings = self.app_state.load_settings_synchronized();
        let active_model_id = if snap.engine_kind == EngineKind::Ollama {
            None
        } else {
            snap.active_model.as_deref().and_then(|p| {
                // Read-only lookup and folder check: never expose unindexed or removed-folder models (H4-08).
                if !is_model_path_in_configured_folders(p, &preferred_engine_settings.model_folders)
                {
                    return None;
                }
                let reg = lock_unpoisoned(&self.opaque_ids);
                reg.lookup_model_id(p)
            })
        };

        let active_profile_real = self
            .app_state
            .load_profiles_synchronized()
            .resolve_active_profile_id();
        let active_profile_id = {
            let mut reg = lock_unpoisoned(&self.opaque_ids);
            Some(reg.register_profile(&active_profile_real))
        };

        let status = self.sanitize_engine_status(&snap.status);

        let last_note = snap.last_note.as_deref().map(|s| self.sanitize_text(s));
        let safety_warnings = snap
            .safety_warnings
            .iter()
            .map(|w| SafetyWarning {
                code: w.code,
                message: self.sanitize_text(&w.message),
            })
            .collect();

        let chat_proxy_available = snap.engine_kind == EngineKind::LlamaCpp
            && matches!(snap.status, EngineStatus::Running { .. });

        WebStatusResponse {
            engine_kind: snap.engine_kind,
            preferred_engine_kind: preferred_engine_settings.active_engine_kind,
            status,
            endpoint: snap.endpoint.clone(),
            pid: snap.pid,
            active_model_name,
            active_model_id,
            active_profile_id,
            restart_attempts: snap.restart_attempts,
            max_restart_attempts: snap.max_restart_attempts,
            auto_restart_enabled: snap.auto_restart_enabled,
            idle_timeout_secs: snap.idle_timeout_secs,
            idle_remaining_secs: snap.idle_remaining_secs,
            last_note,
            last_note_code: snap.last_note_code.clone(),
            safety_warnings,
            metrics_enabled: snap.metrics_enabled,
            tuner_running: self.app_state.tuner.is_running(),
            chat_proxy_available,
        }
    }

    pub fn broadcast_engine_status(&self, snap: &EngineRuntimeSnapshot) {
        if self.sse_clients.load(Ordering::SeqCst) == 0 {
            return;
        }
        let dto = self.sanitize_status(snap);
        if let Ok(json) = serde_json::to_string(&dto) {
            self.broadcast_event("engine_status", json);
        }
    }

    pub fn broadcast_telemetry(&self, sample: &TelemetrySample) {
        if self.sse_clients.load(Ordering::SeqCst) == 0 {
            return;
        }
        let sanitized = self.sanitize_telemetry_sample(sample);
        if let Ok(json) = serde_json::to_string(&sanitized) {
            self.broadcast_event("telemetry_sample", json);
        }
    }

    pub fn broadcast_log(&self, entry: &LogEntry) {
        if self.sse_clients.load(Ordering::SeqCst) == 0 {
            return;
        }
        let sanitized = self.sanitize_log_entry(entry);
        if let Ok(json) = serde_json::to_string(&sanitized) {
            self.broadcast_event("engine_log", json);
        }
    }

    pub fn broadcast_profile_changed(&self, real_profile_id: &str, restarted: bool) {
        if self.sse_clients.load(Ordering::SeqCst) == 0 {
            return;
        }
        let opaque_id = {
            let mut reg = lock_unpoisoned(&self.opaque_ids);
            reg.register_profile(real_profile_id)
        };
        let payload = serde_json::json!({
            "active_profile_id": opaque_id,
            "restarted": restarted,
        });
        if let Ok(json) = serde_json::to_string(&payload) {
            self.broadcast_event("profile_changed", json);
        }
    }
}

fn truncate_utf8_with_marker(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = String::with_capacity(end + WEB_LOG_TRUNCATION_SUFFIX.len());
    out.push_str(&s[..end]);
    out.push_str(WEB_LOG_TRUNCATION_SUFFIX);
    out
}

fn build_bounded_web_logs(shared: &SharedServerState, entries: &[LogEntry]) -> Vec<LogEntry> {
    let mut total_bytes = 0usize;
    let mut rev_out = Vec::with_capacity(entries.len());
    for entry in entries.iter().rev() {
        let sanitized = shared.sanitize_log_entry(entry);
        let approx_bytes = sanitized.line.len().saturating_add(64);
        if !rev_out.is_empty()
            && total_bytes.saturating_add(approx_bytes) > MAX_WEB_LOGS_TOTAL_BYTES
        {
            break;
        }
        total_bytes = total_bytes.saturating_add(approx_bytes);
        rev_out.push(sanitized);
    }
    rev_out.reverse();
    rev_out
}

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// RAII guard decrementing active SSE count and returning [`TelemetrySampler`] to idle zero-polling.
struct SseClientGuard {
    shared: Arc<SharedServerState>,
}

impl Drop for SseClientGuard {
    fn drop(&mut self) {
        self.shared.sse_clients.fetch_sub(1, Ordering::SeqCst);
        self.shared.app_state.telemetry.remove_web_client();
    }
}

/// Streaming HTTP response body backed by a bounded `mpsc` channel for SSE events.
struct SseStreamBody {
    rx: mpsc::Receiver<Bytes>,
    _guard: SseClientGuard,
}

impl Body for SseStreamBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        match self.rx.poll_recv(cx) {
            Poll::Ready(Some(chunk)) => Poll::Ready(Some(Ok(Frame::data(chunk)))),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }
}

/// Unified response body supporting buffered payloads and streaming SSE responses.
enum PanelBody {
    Full(Full<Bytes>),
    Stream(SseStreamBody),
    ProxyStream(ChatProxyStreamBody),
}

impl Body for PanelBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        match self.get_mut() {
            PanelBody::Full(inner) => Pin::new(inner).poll_frame(cx),
            PanelBody::Stream(inner) => Pin::new(inner).poll_frame(cx),
            PanelBody::ProxyStream(inner) => Pin::new(inner).poll_frame(cx),
        }
    }

    fn is_end_stream(&self) -> bool {
        match self {
            PanelBody::Full(inner) => inner.is_end_stream(),
            PanelBody::Stream(_) | PanelBody::ProxyStream(_) => false,
        }
    }

    fn size_hint(&self) -> http_body::SizeHint {
        match self {
            PanelBody::Full(inner) => inner.size_hint(),
            PanelBody::Stream(inner) => inner.size_hint(),
            PanelBody::ProxyStream(inner) => inner.size_hint(),
        }
    }
}

/// `TcpStream` wrapper enforcing a bounded per-write timeout so stalled clients cannot hold slots forever.
struct TimedTcpStream {
    inner: TcpStream,
    write_timeout: Duration,
    write_sleep: Option<Pin<Box<Sleep>>>,
}

impl TimedTcpStream {
    fn new(inner: TcpStream, write_timeout: Duration) -> Self {
        Self {
            inner,
            write_timeout,
            write_sleep: None,
        }
    }
}

impl AsyncRead for TimedTcpStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for TimedTcpStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match Pin::new(&mut self.inner).poll_write(cx, buf) {
            Poll::Ready(res) => {
                self.write_sleep = None;
                Poll::Ready(res)
            }
            Poll::Pending => {
                let timeout = self.write_timeout;
                let sleep = self
                    .write_sleep
                    .get_or_insert_with(|| Box::pin(tokio::time::sleep(timeout)));
                if sleep.as_mut().poll(cx).is_ready() {
                    self.write_sleep = None;
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "web panel write timeout",
                    )));
                }
                Poll::Pending
            }
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Running local web panel HTTP server instance bound strictly to `127.0.0.1`.
pub(crate) struct RunningWebPanel {
    pub shared: Arc<SharedServerState>,
    shutdown_tx: watch::Sender<bool>,
    thread_handle: Option<std::thread::JoinHandle<()>>,
}

impl RunningWebPanel {
    pub fn start(app_state: AppEngineState, config: WebPanelConfig) -> Result<Self, String> {
        let ipv4 = validate_bind_host(&config.bind_host)?;
        let requested_port = config.port.unwrap_or(0);
        let bind_addr = SocketAddr::from((ipv4, requested_port));
        let std_listener = std::net::TcpListener::bind(bind_addr)
            .map_err(|err| format!("Could not bind local web panel on {bind_addr}: {err}"))?;
        std_listener
            .set_nonblocking(true)
            .map_err(|err| format!("Failed to set web panel socket non-blocking: {err}"))?;
        let actual_port = std_listener
            .local_addr()
            .map_err(|err| format!("Failed to read bound web panel port: {err}"))?
            .port();

        let access_token = SecretToken::generate()?;
        let opaque_ids = OpaqueIdRegistry::new()?;
        let (sse_tx, _) = broadcast::channel(64);
        let (generation_tx, _) = watch::channel(0u64);
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

        let initial_settings = app_state.load_settings_synchronized();
        let redaction_roots =
            collect_redaction_roots_with_settings(&app_state.paths, &initial_settings);
        let proxy_client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .build()
            .map_err(|err| format!("Failed to initialize chat proxy HTTP client: {err}"))?;
        let shared = Arc::new(SharedServerState {
            app_state,
            port: actual_port,
            body_read_timeout: config.body_read_timeout,
            redaction_roots: Mutex::new(redaction_roots),
            sessions: Mutex::new(SessionStore::new(
                access_token,
                config.auth_max_failures,
                config.auth_window,
                config.auth_lockout,
                config.session_ttl,
            )),
            opaque_ids: Mutex::new(opaque_ids),
            blocking_cancel: Arc::new(AtomicBool::new(false)),
            model_scan_gate: Arc::new(Semaphore::new(1)),
            chat_proxy_gate: Arc::new(Semaphore::new(MAX_CHAT_PROXY_STREAMS)),
            proxy_client,
            sse_clients: AtomicUsize::new(0),
            sse_tx,
            generation_tx,
        });

        let shared_for_thread = Arc::clone(&shared);
        let max_conns = config.max_concurrent_connections.max(1);
        let header_timeout = config.header_read_timeout;
        let write_timeout = config.write_timeout;

        let thread_handle = std::thread::Builder::new()
            .name("speedia-web-panel".to_owned())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_io()
                    .enable_time()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(err) => {
                        tracing::error!("Failed to create web panel runtime: {err}");
                        return;
                    }
                };

                rt.block_on(async move {
                    let listener = match TcpListener::from_std(std_listener) {
                        Ok(l) => l,
                        Err(err) => {
                            tracing::error!("Failed to adopt web panel TCP listener: {err}");
                            return;
                        }
                    };
                    let conn_limit = Arc::new(Semaphore::new(max_conns));
                    let reject_limit = Arc::new(Semaphore::new(MAX_CONCURRENT_503_REJECTS));
                    let raw_503_bytes: Arc<[u8]> = Arc::from(raw_service_unavailable_response());
                    let mut conn_shutdown_rx = shutdown_rx.clone();

                    loop {
                        tokio::select! {
                            biased;
                            _ = shutdown_rx.changed() => {
                                if *shutdown_rx.borrow() {
                                    break;
                                }
                            }
                            accept_res = listener.accept() => {
                                let (mut stream, _peer) = match accept_res {
                                    Ok(pair) => pair,
                                    Err(err) => {
                                        tracing::debug!("Web panel accept error: {err}");
                                        continue;
                                    }
                                };
                                let Ok(permit) = Arc::clone(&conn_limit).try_acquire_owned() else {
                                    // Connection limit reached (Decision D27): reject immediately with bounded concurrency.
                                    if let Ok(reject_permit) = Arc::clone(&reject_limit).try_acquire_owned() {
                                        let resp_bytes = Arc::clone(&raw_503_bytes);
                                        tokio::spawn(async move {
                                            let _rp = reject_permit;
                                            let _ = tokio::time::timeout(
                                                Duration::from_millis(250),
                                                stream.write_all(&resp_bytes),
                                            ).await;
                                            let _ = stream.shutdown().await;
                                        });
                                    } else {
                                        drop(stream);
                                    }
                                    continue;
                                };

                                let shared_conn = Arc::clone(&shared_for_thread);
                                let mut stop_rx = conn_shutdown_rx.clone();
                                tokio::spawn(async move {
                                    let _permit = permit;
                                    let _ = stream.set_nodelay(true);
                                    let io = TokioIo::new(TimedTcpStream::new(stream, write_timeout));
                                    let service = service_fn(move |req: Request<Incoming>| {
                                        let s = Arc::clone(&shared_conn);
                                        async move { Ok::<_, Infallible>(handle_request(req, s).await) }
                                    });

                                    let mut builder = http1::Builder::new();
                                    builder
                                        .keep_alive(false)
                                        .max_headers(MAX_HEADERS_COUNT)
                                        .max_header_size(MAX_HEADER_BYTES)
                                        .max_buf_size(MAX_HEADER_BYTES)
                                        .timer(TokioTimer::new())
                                        .header_read_timeout(header_timeout);

                                    let conn = builder.serve_connection(io, service);
                                    tokio::pin!(conn);
                                    tokio::select! {
                                        _ = &mut conn => {}
                                        _ = stop_rx.changed() => {
                                            conn.as_mut().graceful_shutdown();
                                            let _ = tokio::time::timeout(Duration::from_millis(300), &mut conn).await;
                                        }
                                    }
                                });
                            }
                        }
                    }

                    // Signal all active SSE streams to disconnect immediately.
                    let next_gen = shared_for_thread.generation_tx.borrow().wrapping_add(1);
                    let _ = shared_for_thread.generation_tx.send(next_gen);
                    let _ = &mut conn_shutdown_rx;
                });
                // Bound blocking task shutdown wait so a slow disk scan never hangs app exit (H4-07).
                rt.shutdown_timeout(RUNTIME_SHUTDOWN_TIMEOUT);
            })
            .map_err(|err| format!("Failed to spawn local web panel server thread: {err}"))?;

        Ok(Self {
            shared,
            shutdown_tx,
            thread_handle: Some(thread_handle),
        })
    }

    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        self.shared.blocking_cancel.store(true, Ordering::SeqCst);
        let next_gen = self.shared.generation_tx.borrow().wrapping_add(1);
        let _ = self.shared.generation_tx.send(next_gen);
        let _ = self.shutdown_tx.send(true);
        if let Some(handle) = self.thread_handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for RunningWebPanel {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

fn empty_response(status: StatusCode) -> Response<PanelBody> {
    apply_security_headers(Response::builder().status(status))
        .body(PanelBody::Full(Full::new(Bytes::new())))
        .unwrap_or_else(|_| Response::new(PanelBody::Full(Full::new(Bytes::new()))))
}

fn json_error_response(status: StatusCode, message: &str) -> Response<PanelBody> {
    let payload = serde_json::to_vec(&WebErrorBody {
        error: message.to_owned(),
    })
    .unwrap_or_else(|_| b"{\"error\":\"internal error\"}".to_vec());
    apply_security_headers(
        Response::builder()
            .status(status)
            .header(header::CONTENT_TYPE, "application/json; charset=utf-8"),
    )
    .body(PanelBody::Full(Full::new(Bytes::from(payload))))
    .unwrap_or_else(|_| empty_response(status))
}

fn json_ok_response<T: serde::Serialize>(value: &T) -> Response<PanelBody> {
    match serde_json::to_vec(value) {
        Ok(bytes) => apply_security_headers(
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "application/json; charset=utf-8"),
        )
        .body(PanelBody::Full(Full::new(Bytes::from(bytes))))
        .unwrap_or_else(|_| empty_response(StatusCode::INTERNAL_SERVER_ERROR)),
        Err(_) => json_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to serialize response.",
        ),
    }
}

fn raw_service_unavailable_response() -> Vec<u8> {
    const BODY: &str = r#"{"error":"Service unavailable"}"#;
    format!(
        "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json; charset=utf-8\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: {WEB_PANEL_CSP}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{BODY}",
        BODY.len()
    )
    .into_bytes()
}

fn method_not_allowed(allow: &'static str) -> Response<PanelBody> {
    apply_security_headers(
        Response::builder()
            .status(StatusCode::METHOD_NOT_ALLOWED)
            .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
            .header(header::ALLOW, allow),
    )
    .body(PanelBody::Full(Full::new(Bytes::from_static(
        b"{\"error\":\"Method not allowed\"}",
    ))))
    .unwrap_or_else(|_| empty_response(StatusCode::METHOD_NOT_ALLOWED))
}

fn too_many_requests(retry_after_secs: u64) -> Response<PanelBody> {
    let mut builder = apply_security_headers(
        Response::builder()
            .status(StatusCode::TOO_MANY_REQUESTS)
            .header(header::CONTENT_TYPE, "application/json; charset=utf-8"),
    );
    if let Ok(val) = HeaderValue::from_str(&retry_after_secs.to_string()) {
        builder = builder.header(header::RETRY_AFTER, val);
    }
    builder
        .body(PanelBody::Full(Full::new(Bytes::from_static(
            b"{\"error\":\"Too many failed authentication attempts. Please wait and try again.\"}",
        ))))
        .unwrap_or_else(|_| empty_response(StatusCode::TOO_MANY_REQUESTS))
}

async fn handle_request(
    req: Request<Incoming>,
    shared: Arc<SharedServerState>,
) -> Response<PanelBody> {
    // 1. Always enforce strict Host == 127.0.0.1:<port> BEFORE auth, routing, or body reads (Decision D26).
    if validate_host_header(req.headers(), shared.port).is_err() {
        return json_error_response(StatusCode::FORBIDDEN, "Forbidden host header.");
    }

    let method = req.method().clone();
    let raw_path = req.uri().path().to_owned();
    let raw_query = req.uri().query().map(str::to_owned);
    let is_handshake = raw_path == "/" && query_has_token_param(raw_query.as_deref());
    let is_top_level_root = raw_path == "/" && method == Method::GET;
    let is_chat_entry = (raw_path == "/chat" || raw_path == "/chat/") && method == Method::GET;
    let is_chat_proxy = raw_path == "/chat" || raw_path.starts_with("/chat/");

    // 1b. Reject non-same-origin requests BEFORE authentication without counting against the rate limiter (Decisions D39 & D41).
    let fetch_site_res = if is_top_level_root || is_handshake || is_chat_entry {
        validate_fetch_site_before_auth(req.headers(), is_handshake)
    } else {
        validate_same_origin_fetch_site(req.headers())
    };
    if fetch_site_res.is_err() {
        return json_error_response(StatusCode::FORBIDDEN, "Cross-site request rejected.");
    }

    // 2. One-time token handshake on `GET /?t=<token>[&next=chat]` (Decision D25 / SPD-02).
    if is_handshake {
        if method != Method::GET {
            return method_not_allowed("GET");
        }
        return handle_token_handshake(raw_query.as_deref(), &shared);
    }

    // 3. Authenticate every other request via `HttpOnly` session cookie (Decision D25).
    let session = match authenticate_cookie(req.headers(), &shared) {
        Ok(sess) => sess,
        Err(resp) => return resp,
    };

    // 3b. Authenticated same-origin `/chat/` reverse proxy to loopback `llama-server` (SPD-02).
    if is_chat_proxy {
        if raw_path == "/chat" {
            if method != Method::GET && method != Method::HEAD {
                return method_not_allowed("GET, HEAD");
            }
            return apply_security_headers(
                Response::builder()
                    .status(StatusCode::FOUND)
                    .header(header::LOCATION, "/chat/"),
            )
            .body(PanelBody::Full(Full::new(Bytes::new())))
            .unwrap_or_else(|_| empty_response(StatusCode::INTERNAL_SERVER_ERROR));
        }
        if method != Method::GET
            && method != Method::HEAD
            && validate_chat_proxy_mutating_headers(req.headers(), shared.port).is_err()
        {
            return json_error_response(StatusCode::FORBIDDEN, "CSRF or Origin validation failed.");
        }
        return handle_chat_proxy(req, &raw_path, raw_query.as_deref(), shared, session).await;
    }

    // 4. Validate CSRF/Origin/Sec-Fetch-Site headers on ANY non-GET/HEAD request BEFORE reading any body (Decision D26).
    if method != Method::GET
        && method != Method::HEAD
        && validate_mutating_headers(req.headers(), shared.port, &session.csrf_token).is_err()
    {
        return json_error_response(StatusCode::FORBIDDEN, "CSRF or Origin validation failed.");
    }

    // 5. Strictly closed route allowlist (Decisions D21 & D22).
    match raw_path.as_str() {
        "/api/session" => {
            if method != Method::GET {
                return method_not_allowed("GET");
            }
            handle_get_session(shared, session).await
        }
        "/api/status" => {
            if method != Method::GET {
                return method_not_allowed("GET");
            }
            handle_get_status(shared).await
        }
        "/api/telemetry" => {
            if method != Method::GET {
                return method_not_allowed("GET");
            }
            let snap = shared.app_state.telemetry.snapshot();
            json_ok_response(&shared.sanitize_telemetry_snapshot(&snap))
        }
        "/api/models" => {
            if method != Method::GET {
                return method_not_allowed("GET");
            }
            handle_get_models(shared).await
        }
        "/api/profiles" => {
            if method != Method::GET {
                return method_not_allowed("GET");
            }
            handle_get_profiles(shared).await
        }
        "/api/logs" => {
            if method != Method::GET {
                return method_not_allowed("GET");
            }
            handle_get_logs(shared).await
        }
        "/events" => {
            if method != Method::GET {
                return method_not_allowed("GET");
            }
            handle_sse_events(shared, session).await
        }
        "/api/engine/start" => {
            if method != Method::POST {
                return method_not_allowed("POST");
            }
            handle_post_engine_start(req, shared).await
        }
        "/api/engine/stop" => {
            if method != Method::POST {
                return method_not_allowed("POST");
            }
            handle_post_engine_stop(req, shared).await
        }
        _ => {
            if let Some((mime, bytes)) = lookup_embedded_asset(&raw_path) {
                if method != Method::GET && method != Method::HEAD {
                    return method_not_allowed("GET, HEAD");
                }
                let body = if method == Method::HEAD {
                    Bytes::new()
                } else {
                    Bytes::from_static(bytes)
                };
                apply_security_headers(
                    Response::builder()
                        .status(StatusCode::OK)
                        .header(header::CONTENT_TYPE, mime),
                )
                .body(PanelBody::Full(Full::new(body)))
                .unwrap_or_else(|_| empty_response(StatusCode::INTERNAL_SERVER_ERROR))
            } else {
                json_error_response(StatusCode::NOT_FOUND, "Not found.")
            }
        }
    }
}

fn with_clear_session_cookie(mut resp: Response<PanelBody>) -> Response<PanelBody> {
    if let Ok(val) = HeaderValue::from_str(format_clear_session_set_cookie()) {
        resp.headers_mut().insert(header::SET_COOKIE, val);
    }
    resp
}

fn handle_token_handshake(
    raw_query: Option<&str>,
    shared: &SharedServerState,
) -> Response<PanelBody> {
    let now = Instant::now();
    let mut store = lock_unpoisoned(&shared.sessions);
    if let Some(rem) = store.handshake_rate_limiter.lockout_remaining_secs(now) {
        return too_many_requests(rem);
    }
    let valid = match (store.access_token.as_ref(), extract_query_token(raw_query)) {
        (Some(expected), Some(candidate)) => expected.ct_matches(&candidate),
        _ => false,
    };
    if !valid {
        if let Some(rem) = store.handshake_rate_limiter.record_failure(now) {
            return too_many_requests(rem);
        }
        return json_error_response(StatusCode::UNAUTHORIZED, "Invalid access token.");
    }

    // Consume the one-time access token immediately upon successful exchange (Decision D38).
    let max_age_secs = store.session_ttl.as_secs().max(1);
    let Ok(session) = store.issue_session(now) else {
        return json_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to establish session.",
        );
    };
    store.access_token = None;
    let cookie_val = format_session_set_cookie(&session.id, max_age_secs);
    let Ok(cookie_header) = HeaderValue::from_str(&cookie_val) else {
        return empty_response(StatusCode::INTERNAL_SERVER_ERROR);
    };
    let redirect_target = extract_safe_next_redirect(raw_query);
    apply_security_headers(
        Response::builder()
            .status(StatusCode::FOUND)
            .header(header::LOCATION, redirect_target)
            .header(header::SET_COOKIE, cookie_header),
    )
    .body(PanelBody::Full(Full::new(Bytes::new())))
    .unwrap_or_else(|_| empty_response(StatusCode::INTERNAL_SERVER_ERROR))
}

fn authenticate_cookie(
    headers: &http::HeaderMap,
    shared: &SharedServerState,
) -> Result<WebSession, Response<PanelBody>> {
    let now = Instant::now();
    let cookie_state = inspect_session_cookie(headers);
    if matches!(cookie_state, SessionCookiePresence::Absent) {
        // Missing credentials are not explicit auth attempts (Decision D39).
        return Err(json_error_response(
            StatusCode::UNAUTHORIZED,
            "Authentication required. Open the URL from the SpeedIA desktop app.",
        ));
    }

    let mut store = lock_unpoisoned(&shared.sessions);
    if let SessionCookiePresence::Present(ref cookie_val) = cookie_state
        && let Some(session) = store.find_session(cookie_val, now)
    {
        return Ok(session);
    }
    // SPD-06: Track stale/invalid cookies separately from token handshakes and instruct the
    // browser to clear the invalid cookie (`Max-Age=0`) so parallel UI fetches cannot self-lockout.
    if let Some(rem) = store.cookie_rate_limiter.lockout_remaining_secs(now) {
        return Err(with_clear_session_cookie(too_many_requests(rem)));
    }
    if let Some(rem) = store.cookie_rate_limiter.record_failure(now) {
        return Err(with_clear_session_cookie(too_many_requests(rem)));
    }
    Err(with_clear_session_cookie(json_error_response(
        StatusCode::UNAUTHORIZED,
        "Authentication required. Open the URL from the SpeedIA desktop app.",
    )))
}

/// Streaming proxy body backed by a bounded `mpsc` channel.
struct ProxyStreamGuard {
    _permit: tokio::sync::OwnedSemaphorePermit,
}

fn is_safe_proxy_subpath(subpath: &str) -> bool {
    if subpath.is_empty() || !subpath.starts_with('/') || subpath.len() > 512 {
        return false;
    }
    if subpath.contains("..")
        || subpath.contains('\\')
        || subpath.contains('\0')
        || subpath.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return false;
    }
    true
}

fn strict_loopback_base_url(endpoint: &str) -> Option<String> {
    let trimmed = endpoint.trim().trim_end_matches('/');
    let port_str = trimmed.strip_prefix("http://127.0.0.1:")?;
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port: u16 = port_str.parse().ok()?;
    if port == 0 {
        return None;
    }
    Some(format!("http://127.0.0.1:{port}"))
}

fn rewrite_root_attr(html: &str, attr_prefix: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(idx) = rest.find(attr_prefix) {
        let after_idx = idx + attr_prefix.len();
        out.push_str(&rest[..after_idx]);
        let tail = &rest[after_idx..];
        // Leave protocol-relative (`//...`) and already-prefixed (`/chat/...`) paths untouched.
        if !tail.starts_with('/')
            && !tail.starts_with("chat/")
            && !tail.starts_with("chat\"")
            && !tail.starts_with("chat'")
        {
            out.push_str("chat/");
        }
        rest = tail;
    }
    out.push_str(rest);
    out
}

fn rewrite_chat_index_html(html: &str) -> String {
    let mut out = rewrite_root_attr(html, "href=\"/");
    out = rewrite_root_attr(&out, "src=\"/");
    out = rewrite_root_attr(&out, "href='/");
    out = rewrite_root_attr(&out, "src='/");
    let base_tag = "<base href=\"/chat/\">";
    if !out.contains("<base ") {
        if let Some(idx) = out.to_ascii_lowercase().find("<head>") {
            let insert_at = idx + "<head>".len();
            out.insert_str(insert_at, base_tag);
        } else if let Some(idx) = out.to_ascii_lowercase().find("<head ")
            && let Some(end_rel) = out[idx..].find('>')
        {
            let insert_at = idx + end_rel + 1;
            out.insert_str(insert_at, base_tag);
        }
    }
    out
}

fn redact_json_value(val: &mut serde_json::Value, shared: &SharedServerState) {
    match val {
        serde_json::Value::String(s) => {
            *s = shared.sanitize_text(s);
        }
        serde_json::Value::Array(items) => {
            for item in items {
                redact_json_value(item, shared);
            }
        }
        serde_json::Value::Object(map) => {
            for v in map.values_mut() {
                redact_json_value(v, shared);
            }
        }
        _ => {}
    }
}

fn should_redact_json_subpath(subpath: &str, content_type: &str) -> bool {
    let ct_lower = content_type.to_ascii_lowercase();
    ct_lower.contains("application/json") || matches!(subpath, "/v1/models" | "/models" | "/props")
}

async fn read_bounded_chat_body(
    req: Request<Incoming>,
    body_timeout: Duration,
) -> Result<Bytes, Response<PanelBody>> {
    if let Some(cl_val) = req.headers().get(header::CONTENT_LENGTH) {
        let Ok(cl_str) = cl_val.to_str() else {
            return Err(json_error_response(
                StatusCode::BAD_REQUEST,
                "Invalid Content-Length header.",
            ));
        };
        let Ok(cl_num) = cl_str.trim().parse::<usize>() else {
            return Err(json_error_response(
                StatusCode::BAD_REQUEST,
                "Invalid Content-Length header.",
            ));
        };
        if cl_num > MAX_CHAT_PROXY_REQUEST_BYTES {
            return Err(json_error_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Chat request body exceeds 4 MiB limit.",
            ));
        }
    }

    let limited = Limited::new(req.into_body(), MAX_CHAT_PROXY_REQUEST_BYTES);
    match tokio::time::timeout(body_timeout, limited.collect()).await {
        Ok(Ok(collected)) => Ok(collected.to_bytes()),
        Ok(Err(err)) => {
            if err.is::<http_body_util::LengthLimitError>() {
                Err(json_error_response(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "Chat request body exceeds 4 MiB limit.",
                ))
            } else {
                Err(json_error_response(
                    StatusCode::BAD_REQUEST,
                    "Malformed request body.",
                ))
            }
        }
        Err(_) => Err(json_error_response(
            StatusCode::REQUEST_TIMEOUT,
            "Request body read timed out.",
        )),
    }
}

struct ChatProxyStreamBody {
    rx: mpsc::Receiver<Bytes>,
    _guard: ProxyStreamGuard,
}

impl Body for ChatProxyStreamBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        match self.rx.poll_recv(cx) {
            Poll::Ready(Some(chunk)) => Poll::Ready(Some(Ok(Frame::data(chunk)))),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }
}

async fn handle_chat_proxy(
    req: Request<Incoming>,
    raw_path: &str,
    raw_query: Option<&str>,
    shared: Arc<SharedServerState>,
    session: WebSession,
) -> Response<PanelBody> {
    let subpath = raw_path.strip_prefix("/chat").unwrap_or("/");
    if !is_safe_proxy_subpath(subpath) {
        return json_error_response(StatusCode::BAD_REQUEST, "Invalid chat proxy path.");
    }

    let method = req.method().clone();
    if !matches!(
        method,
        Method::GET | Method::HEAD | Method::POST | Method::PUT | Method::DELETE
    ) {
        return method_not_allowed("GET, HEAD, POST, PUT, DELETE");
    }

    let snap = shared.app_state.manager.snapshot();
    if snap.engine_kind != EngineKind::LlamaCpp {
        return json_error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "Chat proxy is only available when llama.cpp is running.",
        );
    }
    let EngineStatus::Running { endpoint, .. } = &snap.status else {
        return json_error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "llama-server is not currently running.",
        );
    };
    let Some(base_url) = strict_loopback_base_url(endpoint) else {
        return json_error_response(
            StatusCode::BAD_GATEWAY,
            "Refused non-loopback inference engine endpoint.",
        );
    };

    let Ok(proxy_permit) = Arc::clone(&shared.chat_proxy_gate).try_acquire_owned() else {
        return json_error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "Too many concurrent chat proxy requests.",
        );
    };

    let upstream_url = match raw_query {
        Some(q) if !q.is_empty() => format!("{base_url}{subpath}?{q}"),
        _ => format!("{base_url}{subpath}"),
    };

    let reqwest_method = match reqwest::Method::from_bytes(method.as_str().as_bytes()) {
        Ok(m) => m,
        Err(_) => return method_not_allowed("GET, HEAD, POST, PUT, DELETE"),
    };

    let content_type_hdr = req.headers().get(header::CONTENT_TYPE).cloned();
    let accept_hdr = req.headers().get(header::ACCEPT).cloned();

    let body_bytes = if matches!(method, Method::GET | Method::HEAD) {
        Bytes::new()
    } else {
        match read_bounded_chat_body(req, shared.body_read_timeout).await {
            Ok(b) => b,
            Err(resp) => return resp,
        }
    };

    let mut upstream_req = shared.proxy_client.request(reqwest_method, &upstream_url);
    if let Some(ct) = content_type_hdr.and_then(|v| v.to_str().ok().map(str::to_owned)) {
        upstream_req = upstream_req.header(reqwest::header::CONTENT_TYPE, ct);
    }
    if let Some(accept) = accept_hdr.and_then(|v| v.to_str().ok().map(str::to_owned)) {
        upstream_req = upstream_req.header(reqwest::header::ACCEPT, accept);
    }
    // Always request uncompressed payloads so HTML/JSON sanitization works cleanly.
    upstream_req = upstream_req.header(reqwest::header::ACCEPT_ENCODING, "identity");
    // SPD-01 / SPD-02: Inject the ephemeral Bearer key internally; never forward Cookie/Origin/Host.
    if let Some(api_key) = shared.app_state.manager.active_api_key() {
        upstream_req = upstream_req.bearer_auth(api_key);
    }
    if !body_bytes.is_empty() {
        upstream_req = upstream_req.body(body_bytes);
    }

    let mut upstream_resp = match upstream_req.send().await {
        Ok(resp) => resp,
        Err(err) => {
            tracing::warn!("Chat proxy upstream error: {err}");
            return json_error_response(
                StatusCode::BAD_GATEWAY,
                "Could not reach local llama-server.",
            );
        }
    };

    let status =
        StatusCode::from_u16(upstream_resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let resp_content_type = upstream_resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let is_sse = resp_content_type
        .to_ascii_lowercase()
        .contains("text/event-stream");
    let is_html = subpath == "/" && resp_content_type.to_ascii_lowercase().contains("text/html");
    let should_redact_json = !is_sse && should_redact_json_subpath(subpath, &resp_content_type);

    let mut builder = Response::builder().status(status);
    if !resp_content_type.is_empty()
        && let Ok(ct_val) = HeaderValue::from_str(&resp_content_type)
    {
        builder = builder.header(header::CONTENT_TYPE, ct_val);
    }
    if is_sse {
        builder = builder.header("x-accel-buffering", "no");
    }
    // Note: Intentionally strips ALL Access-Control-*, Set-Cookie, Server, and hop-by-hop headers.
    builder = apply_chat_proxy_security_headers(builder);

    if method == Method::HEAD {
        return builder
            .body(PanelBody::Full(Full::new(Bytes::new())))
            .unwrap_or_else(|_| empty_response(StatusCode::INTERNAL_SERVER_ERROR));
    }

    if is_html {
        let mut buf = Vec::new();
        while let Ok(Some(chunk)) = upstream_resp.chunk().await {
            if buf.len().saturating_add(chunk.len()) > MAX_CHAT_PROXY_HTML_BYTES {
                return json_error_response(
                    StatusCode::BAD_GATEWAY,
                    "Upstream chat HTML exceeded safety limit.",
                );
            }
            buf.extend_from_slice(&chunk);
        }
        let rewritten = rewrite_chat_index_html(&String::from_utf8_lossy(&buf));
        return builder
            .body(PanelBody::Full(Full::new(Bytes::from(rewritten))))
            .unwrap_or_else(|_| empty_response(StatusCode::INTERNAL_SERVER_ERROR));
    }

    if should_redact_json {
        let mut buf = Vec::new();
        let mut oversized = false;
        while let Ok(Some(chunk)) = upstream_resp.chunk().await {
            if buf.len().saturating_add(chunk.len()) > MAX_CHAT_PROXY_JSON_REDACT_BYTES {
                oversized = true;
                break;
            }
            buf.extend_from_slice(&chunk);
        }
        if !oversized {
            let sanitized_bytes = match serde_json::from_slice::<serde_json::Value>(&buf) {
                Ok(mut json_val) => {
                    redact_json_value(&mut json_val, &shared);
                    serde_json::to_vec(&json_val).unwrap_or_else(|_| {
                        shared
                            .sanitize_text(&String::from_utf8_lossy(&buf))
                            .into_bytes()
                    })
                }
                Err(_) => shared
                    .sanitize_text(&String::from_utf8_lossy(&buf))
                    .into_bytes(),
            };
            return builder
                .body(PanelBody::Full(Full::new(Bytes::from(sanitized_bytes))))
                .unwrap_or_else(|_| empty_response(StatusCode::INTERNAL_SERVER_ERROR));
        }
        let (tx, rx) = mpsc::channel::<Bytes>(16);
        let mut gen_rx = shared.generation_tx.subscribe();
        let mut revoked_rx = session.revoked_tx.subscribe();
        let expiry_sleep =
            tokio::time::sleep_until(tokio::time::Instant::from_std(session.expires_at));
        tokio::spawn(async move {
            tokio::pin!(expiry_sleep);
            if !buf.is_empty() && tx.send(Bytes::from(buf)).await.is_err() {
                return;
            }
            loop {
                tokio::select! {
                    biased;
                    _ = tx.closed() => break,
                    _ = gen_rx.changed() => break,
                    _ = revoked_rx.changed() => {
                        if *revoked_rx.borrow() { break; }
                    }
                    _ = &mut expiry_sleep => break,
                    chunk_res = upstream_resp.chunk() => {
                        match chunk_res {
                            Ok(Some(chunk)) => {
                                if tx.send(chunk).await.is_err() { break; }
                            }
                            _ => break,
                        }
                    }
                }
            }
        });
        return builder
            .body(PanelBody::ProxyStream(ChatProxyStreamBody {
                rx,
                _guard: ProxyStreamGuard {
                    _permit: proxy_permit,
                },
            }))
            .unwrap_or_else(|_| empty_response(StatusCode::INTERNAL_SERVER_ERROR));
    }

    let (tx, rx) = mpsc::channel::<Bytes>(16);
    let mut gen_rx = shared.generation_tx.subscribe();
    let mut revoked_rx = session.revoked_tx.subscribe();
    let expiry_sleep = tokio::time::sleep_until(tokio::time::Instant::from_std(session.expires_at));
    tokio::spawn(async move {
        tokio::pin!(expiry_sleep);
        loop {
            tokio::select! {
                biased;
                _ = tx.closed() => break,
                _ = gen_rx.changed() => break,
                _ = revoked_rx.changed() => {
                    if *revoked_rx.borrow() { break; }
                }
                _ = &mut expiry_sleep => break,
                chunk_res = upstream_resp.chunk() => {
                    match chunk_res {
                        Ok(Some(chunk)) => {
                            if tx.send(chunk).await.is_err() { break; }
                        }
                        _ => break,
                    }
                }
            }
        }
    });
    builder
        .body(PanelBody::ProxyStream(ChatProxyStreamBody {
            rx,
            _guard: ProxyStreamGuard {
                _permit: proxy_permit,
            },
        }))
        .unwrap_or_else(|_| empty_response(StatusCode::INTERNAL_SERVER_ERROR))
}

async fn handle_get_session(
    shared: Arc<SharedServerState>,
    session: WebSession,
) -> Response<PanelBody> {
    let shared_for_blocking = Arc::clone(&shared);
    let res = tokio::task::spawn_blocking(move || {
        let active_real = shared_for_blocking
            .app_state
            .load_profiles_synchronized()
            .resolve_active_profile_id();
        let active_opaque = {
            let mut reg = lock_unpoisoned(&shared_for_blocking.opaque_ids);
            reg.register_profile(&active_real)
        };
        WebSessionResponse {
            mode: "web",
            csrf_token: session.csrf_token.expose_secret().to_owned(),
            app_info: build_app_info(),
            active_profile_id: Some(active_opaque),
        }
    })
    .await;
    match res {
        Ok(dto) => json_ok_response(&dto),
        Err(_) => json_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Session lookup task interrupted.",
        ),
    }
}

async fn handle_get_status(shared: Arc<SharedServerState>) -> Response<PanelBody> {
    let res = tokio::task::spawn_blocking(move || {
        let snap = shared.app_state.manager.snapshot();
        shared.sanitize_status(&snap)
    })
    .await;
    match res {
        Ok(dto) => json_ok_response(&dto),
        Err(_) => json_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Status lookup task interrupted.",
        ),
    }
}

async fn handle_get_logs(shared: Arc<SharedServerState>) -> Response<PanelBody> {
    let res = tokio::task::spawn_blocking(move || {
        let settings = shared.app_state.load_settings_synchronized();
        shared.refresh_redaction_roots(&settings);
        let snap = shared.app_state.manager.logs_since(None, MAX_WEB_LOG_LINES);
        let lines = build_bounded_web_logs(&shared, &snap.lines);
        WebLogsResponse {
            lines,
            next_seq: snap.next_seq,
        }
    })
    .await;
    match res {
        Ok(dto) => json_ok_response(&dto),
        Err(_) => json_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Log retrieval task interrupted.",
        ),
    }
}

async fn handle_get_models(shared: Arc<SharedServerState>) -> Response<PanelBody> {
    if shared.blocking_cancel.load(Ordering::SeqCst) {
        return json_error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "Local web panel is shutting down.",
        );
    }
    let scan_permit = match Arc::clone(&shared.model_scan_gate).try_acquire_owned() {
        Ok(permit) => permit,
        Err(_) => {
            return json_error_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "A model scan is already in progress. Try again shortly.",
            );
        }
    };
    let shared_for_blocking = Arc::clone(&shared);
    let scan_res = tokio::task::spawn_blocking(move || {
        // Hold the single-flight permit for the entire blocking scan, even if the HTTP client disconnects.
        let _scan_permit = scan_permit;
        let settings = shared_for_blocking.app_state.load_settings_synchronized();
        shared_for_blocking.refresh_redaction_roots(&settings);
        scan_models_for_state(
            &shared_for_blocking.app_state,
            &shared_for_blocking.blocking_cancel,
        )
    })
    .await;

    let scan = match scan_res {
        Ok(Ok(res)) => res,
        Ok(Err(err)) => {
            tracing::warn!("Web panel model scan error: {err}");
            return json_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not scan configured model folders.",
            );
        }
        Err(_) => {
            return json_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Model listing task interrupted.",
            );
        }
    };

    let mut reg = lock_unpoisoned(&shared.opaque_ids);
    let mut valid_keys = HashSet::with_capacity(scan.models.len());
    let models: Vec<WebModelEntry> = scan
        .models
        .into_iter()
        .map(|entry| {
            let path = Path::new(&entry.path);
            valid_keys.insert(normalize_path_key(path));
            let opaque_id = reg.register_model(path);
            WebModelEntry {
                id: opaque_id,
                name: entry.name,
                total_size_bytes: entry.total_size_bytes,
                architecture: entry.architecture,
                quantization_label: entry.quantization_label,
                parameter_label: entry.parameter_label,
                architecture_kind: entry.architecture_kind,
                max_context_tokens: entry.max_context_tokens,
                fit_max_context_tokens: entry.fit_max_context_tokens,
                multipart: entry.multipart,
                fit_status: entry.fit_status,
                fits: entry.fits,
                performance: entry.performance,
            }
        })
        .collect();
    reg.retain_models(&valid_keys);

    json_ok_response(&WebModelsResponse {
        models,
        scanned_at_unix_ms: scan.scanned_at_unix_ms,
    })
}

fn compute_profile_speed_source(
    bench: Option<&speedia_core::profile::BenchResult>,
    builtin: bool,
    has_partial_cache: bool,
) -> WebProfileSpeedSource {
    match bench {
        None => WebProfileSpeedSource::None,
        Some(b) if b.is_estimated => WebProfileSpeedSource::Estimated,
        Some(_) if builtin && has_partial_cache => WebProfileSpeedSource::Partial,
        Some(_) => WebProfileSpeedSource::Measured,
    }
}

async fn handle_get_profiles(shared: Arc<SharedServerState>) -> Response<PanelBody> {
    let shared_for_blocking = Arc::clone(&shared);
    let catalog_res = tokio::task::spawn_blocking(move || {
        let active_model = shared_for_blocking
            .app_state
            .manager
            .snapshot()
            .active_model;
        build_profile_catalog_for_state(
            &shared_for_blocking.app_state,
            active_model.as_deref(),
            None,
        )
    })
    .await;

    let catalog = match catalog_res {
        Ok(Ok(cat)) => cat,
        Ok(Err(err)) => {
            tracing::warn!("Web panel profile catalog error: {err}");
            return json_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not load profiles.",
            );
        }
        Err(_) => {
            return json_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Profile listing task interrupted.",
            );
        }
    };

    let has_partial_cache = catalog.partial_cache.is_some();
    let mut reg = lock_unpoisoned(&shared.opaque_ids);
    let mut valid_profiles = HashSet::with_capacity(catalog.profiles.len() + 1);
    valid_profiles.insert(catalog.active_profile_id.clone());
    let active_profile_id = reg.register_profile(&catalog.active_profile_id);
    let profiles: Vec<WebProfileEntry> = catalog
        .profiles
        .into_iter()
        .map(|resolved| {
            let p = resolved.profile;
            valid_profiles.insert(p.id.clone());
            let opaque_id = reg.register_profile(&p.id);
            let bench = p.bench_result;
            let speed_source =
                compute_profile_speed_source(bench.as_ref(), p.builtin, has_partial_cache);
            WebProfileEntry {
                id: opaque_id,
                name: p.name,
                goal: p.goal,
                builtin: p.builtin,
                description: p.description,
                bench_tg_tps: bench.as_ref().map(|b| b.tg_tokens_per_sec),
                bench_pp_tps: bench.as_ref().map(|b| b.pp_tokens_per_sec),
                is_estimated: bench.as_ref().is_some_and(|b| b.is_estimated),
                speed_source,
                ctx_size: p.config.ctx_size,
                threads: p.config.threads,
                gpu_layers: p.config.gpu_layers,
                cache_type_k: p.config.cache_type_k,
            }
        })
        .collect();
    reg.retain_profiles(&valid_profiles);

    json_ok_response(&WebProfilesResponse {
        active_profile_id,
        profiles,
        partial_cache: catalog.partial_cache,
    })
}

async fn read_bounded_body(
    req: Request<Incoming>,
    body_timeout: Duration,
) -> Result<Bytes, Response<PanelBody>> {
    // Reject declared Content-Length > MAX_BODY_BYTES before reading a single byte.
    if let Some(cl_val) = req.headers().get(header::CONTENT_LENGTH) {
        let Ok(cl_str) = cl_val.to_str() else {
            return Err(json_error_response(
                StatusCode::BAD_REQUEST,
                "Invalid Content-Length header.",
            ));
        };
        let Ok(cl_num) = cl_str.trim().parse::<usize>() else {
            return Err(json_error_response(
                StatusCode::BAD_REQUEST,
                "Invalid Content-Length header.",
            ));
        };
        if cl_num > MAX_BODY_BYTES {
            return Err(json_error_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Request body exceeds 16 KiB limit.",
            ));
        }
    }

    let limited = Limited::new(req.into_body(), MAX_BODY_BYTES);
    match tokio::time::timeout(body_timeout, limited.collect()).await {
        Ok(Ok(collected)) => Ok(collected.to_bytes()),
        Ok(Err(err)) => {
            if err.is::<http_body_util::LengthLimitError>() {
                Err(json_error_response(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "Request body exceeds 16 KiB limit.",
                ))
            } else {
                Err(json_error_response(
                    StatusCode::BAD_REQUEST,
                    "Malformed request body.",
                ))
            }
        }
        Err(_) => Err(json_error_response(
            StatusCode::REQUEST_TIMEOUT,
            "Request body read timed out.",
        )),
    }
}

fn is_model_path_in_configured_folders(model_path: &Path, folders: &[PathBuf]) -> bool {
    if validate_ipc_local_path(model_path, "model_path").is_err() {
        return false;
    }
    let Ok(model_meta) = std::fs::symlink_metadata(model_path) else {
        return false;
    };
    if speedia_core::models::is_symlink_or_junction(&model_meta)
        || !model_meta.file_type().is_file()
    {
        return false;
    }
    let Ok(canon_model) = std::fs::canonicalize(model_path) else {
        return false;
    };
    for folder in folders {
        let Ok(folder_meta) = std::fs::symlink_metadata(folder) else {
            continue;
        };
        if speedia_core::models::is_symlink_or_junction(&folder_meta)
            || !folder_meta.file_type().is_dir()
        {
            continue;
        }
        let Ok(canon_folder) = std::fs::canonicalize(folder) else {
            continue;
        };
        if !canon_model.starts_with(&canon_folder) {
            continue;
        }
        // Reject symlinks and NTFS junctions on any intermediate directory.
        let mut safe = true;
        let mut cursor = model_path.parent();
        while let Some(dir) = cursor {
            if let Ok(meta) = std::fs::symlink_metadata(dir) {
                if speedia_core::models::is_symlink_or_junction(&meta) {
                    safe = false;
                    break;
                }
            } else {
                safe = false;
                break;
            }
            if std::fs::canonicalize(dir).ok().as_ref() == Some(&canon_folder) {
                break;
            }
            cursor = dir.parent();
        }
        if safe {
            return true;
        }
    }
    false
}

/// Enforces Decision D34 on the server side: the local web panel only starts `llama.cpp`
/// and never switches engines or stops a running Ollama instance to launch another engine.
fn validate_web_panel_start_engine(
    state: &AppEngineState,
    settings: &EngineSettings,
) -> Result<(), &'static str> {
    if settings.active_engine_kind == EngineKind::Ollama {
        return Err(
            "Ollama is currently selected, and the local web panel only starts llama.cpp. Switch the active engine to llama.cpp in the SpeedIA desktop app first.",
        );
    }
    let snap = state.manager.snapshot();
    let ollama_active = snap.engine_kind == EngineKind::Ollama
        && matches!(
            snap.status,
            EngineStatus::Starting | EngineStatus::Running { .. } | EngineStatus::Unhealthy { .. }
        );
    if ollama_active {
        return Err(
            "Ollama is currently running. Stop Ollama in the SpeedIA desktop app before starting llama.cpp from the local web panel.",
        );
    }
    Ok(())
}

/// Enforces Decision D40 and Invariant 26 on the server side: the local web panel controls
/// only `llama.cpp` and refuses to stop Ollama (whether preferred or running).
fn validate_web_panel_stop_engine(
    engine_kind: EngineKind,
    engine_status: &EngineStatus,
    settings: &EngineSettings,
) -> Result<(), &'static str> {
    if settings.active_engine_kind == EngineKind::Ollama {
        return Err(
            "Ollama is currently selected, and the local web panel only controls llama.cpp. Stop Ollama in the SpeedIA desktop app.",
        );
    }
    let ollama_active = engine_kind == EngineKind::Ollama
        && matches!(
            engine_status,
            EngineStatus::Starting | EngineStatus::Running { .. } | EngineStatus::Unhealthy { .. }
        );
    if ollama_active {
        return Err(
            "Ollama is currently running. Stop Ollama in the SpeedIA desktop app instead of the local web panel.",
        );
    }
    Ok(())
}

async fn handle_post_engine_start(
    req: Request<Incoming>,
    shared: Arc<SharedServerState>,
) -> Response<PanelBody> {
    if validate_json_content_type(req.headers()).is_err() {
        return json_error_response(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Content-Type must be application/json.",
        );
    }

    let body_bytes = match read_bounded_body(req, shared.body_read_timeout).await {
        Ok(b) => b,
        Err(resp) => return resp,
    };

    let payload: WebStartEngineRequest = match serde_json::from_slice(&body_bytes) {
        Ok(p) => p,
        Err(_) => {
            return json_error_response(
                StatusCode::BAD_REQUEST,
                "Invalid JSON body; expected opaque model_id and profile_id.",
            );
        }
    };

    if !is_valid_opaque_id(&payload.model_id, 'm') || !is_valid_opaque_id(&payload.profile_id, 'p')
    {
        return json_error_response(
            StatusCode::BAD_REQUEST,
            "Invalid opaque model_id or profile_id.",
        );
    }

    let (model_path, real_profile_id) = {
        let reg = lock_unpoisoned(&shared.opaque_ids);
        let Some(model_path) = reg.lookup_model_path(&payload.model_id) else {
            return json_error_response(
                StatusCode::BAD_REQUEST,
                "Unknown model_id; refresh the model list first.",
            );
        };
        let Some(real_profile_id) = reg.lookup_profile_real_id(&payload.profile_id) else {
            return json_error_response(
                StatusCode::BAD_REQUEST,
                "Unknown profile_id; refresh the profile list first.",
            );
        };
        (model_path, real_profile_id)
    };

    let shared_for_launch = Arc::clone(&shared);
    let model_path_for_check = model_path.clone();
    let profile_id_for_check = real_profile_id.clone();
    let launch_res = tokio::task::spawn_blocking(move || {
        let settings = shared_for_launch.app_state.load_settings_synchronized();
        shared_for_launch.refresh_redaction_roots(&settings);
        let options =
            lifecycle_options_from_settings(&settings, &shared_for_launch.app_state.system_guard);
        launch_with_profile_for_web_panel(
            &shared_for_launch.app_state,
            &real_profile_id,
            &model_path,
            options,
            move |state, current_settings| {
                validate_web_panel_start_engine(state, current_settings)
                    .map_err(WebPanelLaunchError::Policy)?;
                if !is_model_path_in_configured_folders(
                    &model_path_for_check,
                    &current_settings.model_folders,
                ) {
                    return Err(WebPanelLaunchError::BadRequest(
                        "Selected model is no longer inside a configured model folder; refresh the model list.",
                    ));
                }
                if builtin_goal_for_id(&profile_id_for_check).is_none() {
                    let exists = {
                        let _pg = lock_unpoisoned(&state.profiles_io_lock);
                        state
                            .load_profiles_checked()
                            .custom_profiles
                            .iter()
                            .any(|p| p.id == profile_id_for_check)
                    };
                    if !exists {
                        return Err(WebPanelLaunchError::BadRequest(
                            "Selected profile no longer exists; refresh the profile list.",
                        ));
                    }
                }
                Ok(())
            },
        )
    })
    .await;

    match launch_res {
        Ok(Ok(snap)) => {
            let status_dto = shared.sanitize_status(&snap);
            json_ok_response(&status_dto)
        }
        Ok(Err(WebPanelLaunchError::BadRequest(msg))) => {
            tracing::warn!("Web panel engine start rejected by ID revalidation: {msg}");
            json_error_response(StatusCode::BAD_REQUEST, msg)
        }
        Ok(Err(WebPanelLaunchError::Policy(msg))) => {
            tracing::warn!("Web panel engine start rejected by engine policy: {msg}");
            json_error_response(StatusCode::CONFLICT, msg)
        }
        Ok(Err(WebPanelLaunchError::Launch(err))) => {
            tracing::warn!("Web panel engine start rejected/failed: {err}");
            // Never leak local file paths or tokens in HTTP error responses.
            json_error_response(
                StatusCode::CONFLICT,
                "Could not start inference engine with the selected model and profile. Check the SpeedIA desktop app for details.",
            )
        }
        Err(_) => json_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Engine launch task interrupted.",
        ),
    }
}

async fn handle_post_engine_stop(
    req: Request<Incoming>,
    shared: Arc<SharedServerState>,
) -> Response<PanelBody> {
    if validate_json_content_type(req.headers()).is_err() {
        return json_error_response(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Content-Type must be application/json.",
        );
    }

    let body_bytes = match read_bounded_body(req, shared.body_read_timeout).await {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    if !body_bytes.is_empty() && body_bytes.as_ref().trim_ascii() != b"{}" {
        return json_error_response(
            StatusCode::BAD_REQUEST,
            "Unexpected request body for engine stop.",
        );
    }

    let shared_for_stop = Arc::clone(&shared);
    let stop_res = tokio::task::spawn_blocking(move || {
        let _coord = lock_unpoisoned(&shared_for_stop.app_state.engine_lifecycle_coord);
        let settings = {
            let _sg = lock_unpoisoned(&shared_for_stop.app_state.settings_io_lock);
            shared_for_stop.app_state.load_settings_checked()
        };
        let mut policy_err: Option<&'static str> = None;
        let res =
            shared_for_stop
                .app_state
                .manager
                .stop_if_allowed(|engine_kind, engine_status| {
                    if let Err(msg) =
                        validate_web_panel_stop_engine(engine_kind, engine_status, &settings)
                    {
                        policy_err = Some(msg);
                        return Err(msg.to_owned());
                    }
                    Ok(())
                });
        match (policy_err, res) {
            (Some(msg), _) => Err(WebPanelLaunchError::Policy(msg)),
            (None, Ok(snap)) => Ok(snap),
            (None, Err(err)) => Err(WebPanelLaunchError::Launch(err.to_string())),
        }
    })
    .await;
    match stop_res {
        Ok(Ok(snap)) => json_ok_response(&shared.sanitize_status(&snap)),
        Ok(Err(WebPanelLaunchError::BadRequest(msg))) => {
            json_error_response(StatusCode::BAD_REQUEST, msg)
        }
        Ok(Err(WebPanelLaunchError::Policy(msg))) => {
            tracing::warn!("Web panel engine stop rejected by engine policy: {msg}");
            json_error_response(StatusCode::CONFLICT, msg)
        }
        Ok(Err(WebPanelLaunchError::Launch(err))) => {
            tracing::warn!("Web panel engine stop failed: {err}");
            json_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not stop the inference engine.",
            )
        }
        Err(_) => json_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Engine stop task interrupted.",
        ),
    }
}

async fn handle_sse_events(
    shared: Arc<SharedServerState>,
    session: WebSession,
) -> Response<PanelBody> {
    let mut session_revoked_rx = session.revoked_tx.subscribe();
    let expires_at = session.expires_at;
    if Instant::now() >= expires_at || *session_revoked_rx.borrow() {
        return json_error_response(StatusCode::UNAUTHORIZED, "Session expired or revoked.");
    }

    // Atomically reserve an SSE client slot under MAX_SSE_CLIENTS.
    let reserved = shared
        .sse_clients
        .try_update(Ordering::SeqCst, Ordering::SeqCst, |curr| {
            if curr < MAX_SSE_CLIENTS {
                Some(curr.saturating_add(1))
            } else {
                None
            }
        });
    if reserved.is_err() {
        return json_error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "Too many active event stream clients.",
        );
    }

    shared.app_state.telemetry.add_web_client();
    let guard = SseClientGuard {
        shared: Arc::clone(&shared),
    };

    let (tx, rx) = mpsc::channel::<Bytes>(SSE_CHANNEL_CAPACITY);
    let mut event_rx = shared.sse_tx.subscribe();
    let mut gen_rx = shared.generation_tx.subscribe();
    let shared_for_init = Arc::clone(&shared);
    let initial_status = tokio::task::spawn_blocking(move || {
        shared_for_init.sanitize_status(&shared_for_init.app_state.manager.snapshot())
    })
    .await
    .ok();
    let expiry_sleep = tokio::time::sleep_until(tokio::time::Instant::from_std(expires_at));

    tokio::spawn(async move {
        tokio::pin!(expiry_sleep);
        let _ = tx.try_send(Bytes::from_static(b": connected\n\n"));
        if let Some(status) = initial_status
            && let Ok(json) = serde_json::to_string(&status)
            && json.len() <= MAX_SSE_EVENT_BYTES
        {
            let frame = format!("event: engine_status\ndata: {json}\n\n");
            let _ = tx.try_send(Bytes::from(frame));
        }

        let mut keepalive = tokio::time::interval(SSE_KEEPALIVE_INTERVAL);
        keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        keepalive.tick().await;
        let mut consecutive_full_drops: u8 = 0;

        loop {
            tokio::select! {
                biased;
                _ = tx.closed() => break,
                changed = gen_rx.changed() => {
                    let _ = changed;
                    break;
                }
                changed = session_revoked_rx.changed() => {
                    let _ = changed;
                    if *session_revoked_rx.borrow() {
                        break;
                    }
                }
                _ = &mut expiry_sleep => {
                    break;
                }
                ev = event_rx.recv() => {
                    match ev {
                        Ok(item) => {
                            if item.json_data.len() <= MAX_SSE_EVENT_BYTES {
                                let frame = format!("event: {}\ndata: {}\n\n", item.event_name, item.json_data);
                                match tx.try_send(Bytes::from(frame)) {
                                    Ok(()) => consecutive_full_drops = 0,
                                    Err(mpsc::error::TrySendError::Closed(_)) => break,
                                    Err(mpsc::error::TrySendError::Full(_)) => {
                                        consecutive_full_drops = consecutive_full_drops.saturating_add(1);
                                        if consecutive_full_drops >= MAX_SSE_CONSECUTIVE_FULL_DROPS {
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
                _ = keepalive.tick() => {
                    match tx.try_send(Bytes::from_static(b": keepalive\n\n")) {
                        Ok(()) => consecutive_full_drops = 0,
                        Err(mpsc::error::TrySendError::Closed(_))
                        | Err(mpsc::error::TrySendError::Full(_)) => break,
                    }
                }
            }
        }
    });

    apply_security_headers(
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/event-stream; charset=utf-8")
            .header("x-accel-buffering", "no"),
    )
    .body(PanelBody::Stream(SseStreamBody { rx, _guard: guard }))
    .unwrap_or_else(|_| empty_response(StatusCode::INTERNAL_SERVER_ERROR))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn h4_09_web_log_redaction_truncates_oversized_lines() {
        let root = std::env::temp_dir().join(format!("speedia_h4_09_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = speedia_engine::SpeediaPaths::from_base_dir(&root);
        let _ = paths.ensure_dirs();
        let platform: Arc<dyn speedia_platform::Platform> =
            Arc::new(speedia_platform::MockPlatform::windows_with_high_performance());
        let app_state = AppEngineState::with_platform(paths, platform);
        let panel = RunningWebPanel::start(app_state.clone(), WebPanelConfig::default())
            .expect("start panel");

        let huge_line = format!(
            r"loading C:\Users\Alice\secret.gguf {}",
            "a".repeat(60 * 1024)
        );
        let entry = LogEntry {
            seq: 1,
            timestamp_unix_ms: 1,
            stream: speedia_engine::LogStream::Stdout,
            line: huge_line,
        };
        let sanitized = panel.shared.sanitize_log_entry(&entry);
        assert!(
            !sanitized.line.contains("Alice"),
            "log line leaked local path"
        );
        assert!(
            sanitized.line.len() <= 4 * 1024 + 32,
            "oversized web log line must be capped near 4 KiB, got {} bytes",
            sanitized.line.len()
        );

        let entries: Vec<LogEntry> = (1..=200u64)
            .map(|seq| LogEntry {
                seq,
                timestamp_unix_ms: seq,
                stream: speedia_engine::LogStream::Stdout,
                line: format!(
                    r"seq={seq} C:\Users\Alice\secret.gguf {}",
                    "b".repeat(60 * 1024)
                ),
            })
            .collect();
        let bounded = build_bounded_web_logs(&panel.shared, &entries);
        let total_json = serde_json::to_vec(&WebLogsResponse {
            lines: bounded.clone(),
            next_seq: 201,
        })
        .expect("serialize bounded logs");
        assert!(
            total_json.len() < 320 * 1024,
            "total bounded logs JSON must stay < 320 KiB, got {} bytes",
            total_json.len()
        );
        assert_eq!(bounded.last().map(|l| l.seq), Some(200));
        for line in &bounded {
            assert!(!line.line.contains("Alice"));
        }

        panel.stop();
        app_state.telemetry.shutdown();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn h6_07_profile_speed_source_and_partial_cache_serialization() {
        let cfg = speedia_core::engine_config::EngineConfig::default();
        let measured = speedia_core::profile::BenchResult {
            schema: speedia_core::profile::BENCH_RESULT_SCHEMA_V1.to_owned(),
            config: cfg.clone(),
            pp_tokens_per_sec: 200.0,
            tg_tokens_per_sec: 30.0,
            repetitions: 3,
            power_state: None,
            engine_version: None,
            is_estimated: false,
        };
        let estimated = speedia_core::profile::BenchResult {
            is_estimated: true,
            ..measured.clone()
        };

        assert_eq!(
            compute_profile_speed_source(None, true, true),
            WebProfileSpeedSource::None
        );
        assert_eq!(
            compute_profile_speed_source(Some(&estimated), true, true),
            WebProfileSpeedSource::Estimated
        );
        assert_eq!(
            compute_profile_speed_source(Some(&measured), true, true),
            WebProfileSpeedSource::Partial
        );
        assert_eq!(
            compute_profile_speed_source(Some(&measured), false, true),
            WebProfileSpeedSource::Measured
        );
        assert_eq!(
            compute_profile_speed_source(Some(&measured), true, false),
            WebProfileSpeedSource::Measured
        );

        let without_notice = serde_json::to_value(WebProfilesResponse {
            active_profile_id: "p_000000000000000000000001".to_owned(),
            profiles: Vec::new(),
            partial_cache: None,
        })
        .expect("serialize without partial_cache");
        assert!(without_notice.get("partial_cache").is_none());

        let with_notice = serde_json::to_value(WebProfilesResponse {
            active_profile_id: "p_000000000000000000000001".to_owned(),
            profiles: Vec::new(),
            partial_cache: Some(speedia_engine::PartialCacheNotice {
                steps_done: 3,
                steps_total: 6,
            }),
        })
        .expect("serialize with partial_cache");
        assert_eq!(with_notice["partial_cache"]["steps_done"], 3);
        assert_eq!(with_notice["partial_cache"]["steps_total"], 6);
    }
}
