//! Strictly sanitized Data Transfer Objects for the local web panel (Decisions D21–D23).
//!
//! No full filesystem paths (`binary_path`, `active_model`, `folder`, `log_file_path`,
//! `model_path`) are ever serialized to web panel clients.

use std::fmt;

use serde::{Deserialize, Serialize};
use speedia_core::OptimizationGoal;
use speedia_core::models::{ModelArchitectureKind, ModelPerformance, MultipartStatus};
use speedia_core::planner::{FitStatus, KvCacheType};
use speedia_core::restore::SafetyWarning;
use speedia_engine::{EngineKind, EngineNoteCode, EngineStatus, LogEntry, PartialCacheNotice};

use crate::AppInfo;

/// Status snapshot returned strictly to the Tauri desktop settings UI (NEVER over HTTP).
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct WebPanelStatusSnapshot {
    pub enabled: bool,
    pub running: bool,
    pub bind_host: String,
    pub configured_port: Option<u16>,
    pub active_port: Option<u16>,
    pub url_with_token: Option<String>,
    pub active_sessions: usize,
    pub sse_clients: usize,
    pub last_error: Option<String>,
}

impl fmt::Debug for WebPanelStatusSnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebPanelStatusSnapshot")
            .field("enabled", &self.enabled)
            .field("running", &self.running)
            .field("bind_host", &self.bind_host)
            .field("configured_port", &self.configured_port)
            .field("active_port", &self.active_port)
            .field(
                "url_with_token",
                &self.url_with_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("active_sessions", &self.active_sessions)
            .field("sse_clients", &self.sse_clients)
            .field("last_error", &self.last_error)
            .finish()
    }
}

/// Response for `GET /api/session` providing session metadata and per-session CSRF token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WebSessionResponse {
    pub mode: &'static str,
    pub csrf_token: String,
    pub app_info: AppInfo,
    pub active_profile_id: Option<String>,
}

/// Sanitized engine runtime status for `GET /api/status` and SSE `engine_status` events.
/// Intentionally omits all local filesystem paths (`binary_path`, `active_model`, `log_file_path`, `command_line`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WebStatusResponse {
    pub engine_kind: EngineKind,
    pub preferred_engine_kind: EngineKind,
    pub status: EngineStatus,
    pub endpoint: Option<String>,
    pub pid: Option<u32>,
    pub active_model_name: Option<String>,
    pub active_model_id: Option<String>,
    pub active_profile_id: Option<String>,
    pub restart_attempts: u32,
    pub max_restart_attempts: u32,
    pub auto_restart_enabled: bool,
    pub idle_timeout_secs: Option<u64>,
    pub idle_remaining_secs: Option<u64>,
    pub last_note: Option<String>,
    pub last_note_code: Option<EngineNoteCode>,
    pub safety_warnings: Vec<SafetyWarning>,
    pub metrics_enabled: bool,
    pub tuner_running: bool,
    /// True when the authenticated same-origin `/chat/` reverse proxy is ready (SPD-02).
    pub chat_proxy_available: bool,
}

/// Sanitized model entry for `GET /api/models` (Decision D21 & D23: opaque ID, zero paths).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WebModelEntry {
    pub id: String,
    pub name: String,
    pub total_size_bytes: u64,
    pub architecture: String,
    pub quantization_label: String,
    pub parameter_label: Option<String>,
    pub architecture_kind: ModelArchitectureKind,
    pub max_context_tokens: u32,
    pub fit_max_context_tokens: u32,
    pub multipart: MultipartStatus,
    pub fit_status: FitStatus,
    pub fits: bool,
    pub performance: ModelPerformance,
}

/// Response for `GET /api/models`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WebModelsResponse {
    pub models: Vec<WebModelEntry>,
    pub scanned_at_unix_ms: u64,
}

/// Explicit provenance of a profile's displayed token speed (Invariant 24 / H6-07).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WebProfileSpeedSource {
    None,
    Measured,
    Partial,
    Estimated,
}

/// Sanitized profile entry for `GET /api/profiles` (Decision D23: opaque ID, zero paths).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WebProfileEntry {
    pub id: String,
    pub name: String,
    pub goal: OptimizationGoal,
    pub builtin: bool,
    pub description: Option<String>,
    pub bench_tg_tps: Option<f64>,
    pub bench_pp_tps: Option<f64>,
    pub is_estimated: bool,
    pub speed_source: WebProfileSpeedSource,
    pub ctx_size: Option<u32>,
    pub threads: Option<u32>,
    pub gpu_layers: Option<u32>,
    pub cache_type_k: Option<KvCacheType>,
}

/// Response for `GET /api/profiles`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WebProfilesResponse {
    pub active_profile_id: String,
    pub profiles: Vec<WebProfileEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partial_cache: Option<PartialCacheNotice>,
}

/// Response for `GET /api/logs` (bounded recent lines, omitting local `log_file_path`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WebLogsResponse {
    pub lines: Vec<LogEntry>,
    pub next_seq: u64,
}

/// Request body for `POST /api/engine/start` accepting strictly opaque IDs (Decision D23).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebStartEngineRequest {
    pub model_id: String,
    pub profile_id: String,
}

/// Sanitized error payload returned by HTTP API endpoints.
#[derive(Debug, Clone, Serialize)]
pub struct WebErrorBody {
    pub error: String,
}
