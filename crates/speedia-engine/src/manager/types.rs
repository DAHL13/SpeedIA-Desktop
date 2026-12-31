use std::path::PathBuf;
use std::process::Child;
use std::sync::Arc;
use std::time::{Instant, SystemTime};

use serde::{Deserialize, Serialize};
use speedia_core::engine_config::{EngineConfig, OmittedFlagWarning, SupportedFlags};
use speedia_core::restore::{SafetyWarning, SystemTuningOptions};
use speedia_platform::InstanceLock;

use crate::EngineError;
use crate::discovery::{MAX_IDLE_TIMEOUT_SECS, MAX_RESTART_ATTEMPTS};
use crate::job_object::ProcessJobGuard;
use crate::logs::PipeReaderHandles;
use crate::ollama::OllamaModelOptions;
use crate::probe::EngineProbeResult;
use crate::traits::{EngineKind, EngineStatus};

use super::api_key::EngineApiKey;

/// Result of polling `llama-server`'s `/health` endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HealthCheckResult {
    Ready,
    Loading { message: String },
    Unhealthy { reason: String },
}

/// Optional automatic restart configuration when `llama-server` crashes unexpectedly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoRestartConfig {
    pub enabled: bool,
    pub max_attempts: u32,
    pub backoff_ms: u64,
}

impl Default for AutoRestartConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            max_attempts: 2,
            backoff_ms: 500,
        }
    }
}

/// Minimum restart backoff delay in milliseconds.
pub const MIN_RESTART_BACKOFF_MS: u64 = 50;

/// Maximum restart backoff delay in milliseconds (60 seconds).
pub const MAX_RESTART_BACKOFF_MS: u64 = 60_000;

/// Minimum engine startup health-check timeout in seconds.
pub const MIN_STARTUP_TIMEOUT_SECS: u64 = 5;

/// Maximum engine startup health-check timeout in seconds (10 minutes).
pub const MAX_STARTUP_TIMEOUT_SECS: u64 = 600;

pub(super) const fn default_require_api_key() -> bool {
    true
}

/// Lifecycle options governing idle model unloading, automatic restarts, and OS safety tuning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LifecycleOptions {
    pub idle_timeout_secs: Option<u64>,
    pub auto_restart: AutoRestartConfig,
    pub startup_timeout_secs: u64,
    #[serde(default)]
    pub system_tuning: SystemTuningOptions,
    /// Generate and pass an ephemeral per-session `--api-key` to `llama-server` when supported (SPD-01).
    #[serde(default = "default_require_api_key")]
    pub require_api_key: bool,
    /// Write ephemeral owner-only `engine_session.json` while running so same-user SpeedIA Router can connect (opt-in, default: false).
    #[serde(default)]
    pub allow_local_router_bridge: bool,
}

impl LifecycleOptions {
    /// Validates IPC/runtime bounds for restart, backoff, startup, and idle timeouts.
    pub fn validate(&self) -> Result<(), EngineError> {
        if self.auto_restart.max_attempts > MAX_RESTART_ATTEMPTS {
            return Err(EngineError::InvalidConfig(format!(
                "auto_restart.max_attempts must be <= {MAX_RESTART_ATTEMPTS}, got {}",
                self.auto_restart.max_attempts
            )));
        }
        if !(MIN_RESTART_BACKOFF_MS..=MAX_RESTART_BACKOFF_MS)
            .contains(&self.auto_restart.backoff_ms)
        {
            return Err(EngineError::InvalidConfig(format!(
                "auto_restart.backoff_ms must be within {MIN_RESTART_BACKOFF_MS}..={MAX_RESTART_BACKOFF_MS}, got {}",
                self.auto_restart.backoff_ms
            )));
        }
        if !(MIN_STARTUP_TIMEOUT_SECS..=MAX_STARTUP_TIMEOUT_SECS)
            .contains(&self.startup_timeout_secs)
        {
            return Err(EngineError::InvalidConfig(format!(
                "startup_timeout_secs must be within {MIN_STARTUP_TIMEOUT_SECS}..={MAX_STARTUP_TIMEOUT_SECS}, got {}",
                self.startup_timeout_secs
            )));
        }
        if let Some(secs) = self.idle_timeout_secs
            && !(1..=MAX_IDLE_TIMEOUT_SECS).contains(&secs)
        {
            return Err(EngineError::InvalidConfig(format!(
                "idle_timeout_secs must be within 1..={MAX_IDLE_TIMEOUT_SECS}, got {secs}"
            )));
        }
        Ok(())
    }
}

impl Default for LifecycleOptions {
    fn default() -> Self {
        Self {
            idle_timeout_secs: None,
            auto_restart: AutoRestartConfig::default(),
            startup_timeout_secs: 120,
            system_tuning: SystemTuningOptions::default(),
            require_api_key: true,
            allow_local_router_bridge: false,
        }
    }
}

/// Structured reason code for [`EngineRuntimeSnapshot::last_note_code`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EngineNoteCode {
    RetryingWithoutMlock,
    AutoRestarting { attempt: u32, max_attempts: u32 },
    IdleUnloadSuspendedSlotsHttp { status_code: u16 },
    UnloadedDueToInactivity,
    OllamaPreloadFailed { model: String },
}

/// Serializable runtime snapshot exposed to the UI and CLI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineRuntimeSnapshot {
    #[serde(default)]
    pub engine_kind: EngineKind,
    pub status: EngineStatus,
    pub binary_path: Option<PathBuf>,
    pub active_model: Option<PathBuf>,
    pub endpoint: Option<String>,
    pub pid: Option<u32>,
    pub command_args: Vec<String>,
    #[serde(default)]
    pub env_vars: Vec<(String, String)>,
    pub command_line: Option<String>,
    pub omitted_flags: Vec<OmittedFlagWarning>,
    pub restart_attempts: u32,
    pub max_restart_attempts: u32,
    pub auto_restart_enabled: bool,
    pub idle_timeout_secs: Option<u64>,
    pub idle_remaining_secs: Option<u64>,
    pub last_note: Option<String>,
    #[serde(default)]
    pub last_note_code: Option<EngineNoteCode>,
    pub log_file_path: PathBuf,
    #[serde(default)]
    pub safety_warnings: Vec<SafetyWarning>,
    #[serde(default)]
    pub metrics_enabled: bool,
    /// True when the active `llama-server` process was launched with an ephemeral API key (SPD-01).
    /// The key itself is NEVER serialized in snapshots or logs.
    #[serde(default)]
    pub api_key_protected: bool,
    /// True when ephemeral `engine_session.json` is actively published for local SpeedIA Router (never exposes the key).
    #[serde(default)]
    pub router_bridge_active: bool,
}

pub(super) type StatusListener = Arc<dyn Fn(&EngineRuntimeSnapshot) + Send + Sync>;

#[derive(Debug, Clone)]
pub(super) struct CachedProbe {
    pub(super) path: PathBuf,
    pub(super) file_len: u64,
    pub(super) modified: Option<SystemTime>,
    pub(super) result: EngineProbeResult,
}

pub(super) struct ManagerState {
    pub(super) stop_requested: bool,
    pub(super) active_kind: EngineKind,
    pub(super) status: EngineStatus,
    pub(super) child: Option<Child>,
    pub(super) job_guard: Option<ProcessJobGuard>,
    pub(super) pipe_readers: Option<PipeReaderHandles>,
    pub(super) run_start_seq: u64,
    pub(super) instance_lock: Option<InstanceLock>,
    pub(super) active_binary: Option<PathBuf>,
    pub(super) active_config: Option<EngineConfig>,
    pub(super) active_supported_flags: Option<SupportedFlags>,
    pub(super) active_options: Option<LifecycleOptions>,
    pub(super) active_env_vars: Vec<(String, String)>,
    pub(super) active_api_key: Option<EngineApiKey>,
    pub(super) active_ollama_model: Option<String>,
    pub(super) active_ollama_options: Option<OllamaModelOptions>,
    pub(super) command_args: Vec<String>,
    pub(super) omitted_flags: Vec<OmittedFlagWarning>,
    pub(super) restart_attempts: u32,
    pub(super) mlock_fallback_used: bool,
    pub(super) idle_unload_suspended: bool,
    pub(super) last_activity: Instant,
    pub(super) last_note: Option<String>,
    pub(super) last_note_code: Option<EngineNoteCode>,
    pub(super) safety_warnings: Vec<SafetyWarning>,
    pub(super) metrics_enabled: bool,
    pub(super) session_started_at_unix_ms: Option<u64>,
    pub(super) router_bridge_active: bool,
}

pub(super) fn set_note(guard: &mut ManagerState, code: EngineNoteCode, note: impl Into<String>) {
    guard.last_note = Some(note.into());
    guard.last_note_code = Some(code);
}

pub(super) fn clear_note(guard: &mut ManagerState) {
    guard.last_note = None;
    guard.last_note_code = None;
}
