//! Process lifecycle, health checks, auto-restart, and idle model unloading for `llama-server`.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use speedia_core::catalog::ParamCatalog;
use speedia_core::engine_config::{
    EngineConfig, OmittedFlagWarning, SupportedFlags, build_command, format_command_line,
};
use speedia_core::restore::{SafetyWarning, SafetyWarningCode, SystemTuningOptions};
use speedia_platform::{InstanceLock, SystemGuard, SystemTuningOutcome, current_platform};

use crate::EngineError;
use crate::discovery::{ApprovedEngineBinary, MAX_IDLE_TIMEOUT_SECS, MAX_RESTART_ATTEMPTS};
use crate::job_object::{ProcessJobGuard, poll_child_exit_and_cleanup, terminate_child_and_guard};
use crate::logs::{
    EngineLogStore, LogEntry, LogSnapshot, LogStream, PipeReaderHandles, spawn_pipe_readers,
};
use crate::ollama::{
    OllamaModelOptions, build_ollama_env, check_ollama_health_with_client,
    format_ollama_command_preview, preload_ollama_model, resolve_ollama_binary,
    unload_ollama_model,
};
use crate::paths::SpeediaPaths;
use crate::probe::{EngineProbeResult, configure_background_command, probe_llama_server_approved};
use crate::traits::{EngineKind, EngineStatus};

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

const fn default_require_api_key() -> bool {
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
}

type StatusListener = Arc<dyn Fn(&EngineRuntimeSnapshot) + Send + Sync>;

#[derive(Debug, Clone)]
struct CachedProbe {
    path: PathBuf,
    file_len: u64,
    modified: Option<SystemTime>,
    result: EngineProbeResult,
}

/// Ephemeral 256-bit API key generated per `llama-server` session (SPD-01).
/// Always prints `[REDACTED]` in `Debug` and `Display`.
#[derive(Clone)]
struct EngineApiKey(String);

impl EngineApiKey {
    fn generate() -> Result<Self, EngineError> {
        let mut raw = [0_u8; 32];
        getrandom::fill(&mut raw).map_err(|err| {
            EngineError::Runtime(format!("OS cryptographic RNG unavailable: {err}"))
        })?;
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut hex = String::with_capacity(64);
        for b in raw {
            hex.push(HEX[usize::from(b >> 4)] as char);
            hex.push(HEX[usize::from(b & 0x0f)] as char);
        }
        Ok(Self(hex))
    }

    fn expose_secret(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for EngineApiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl std::fmt::Display for EngineApiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[REDACTED]")
    }
}

const REDACTED_API_KEY_PLACEHOLDER: &str = "[REDACTED]";

fn append_api_key_args(
    base_args: &[String],
    api_key: Option<&EngineApiKey>,
) -> (Vec<String>, Vec<String>) {
    let mut spawn_args = base_args.to_vec();
    let mut display_args = base_args.to_vec();
    if let Some(key) = api_key {
        spawn_args.push("--api-key".to_owned());
        spawn_args.push(key.expose_secret().to_owned());
        display_args.push("--api-key".to_owned());
        display_args.push(REDACTED_API_KEY_PLACEHOLDER.to_owned());
    }
    (spawn_args, display_args)
}

fn materialize_redacted_api_key_args(
    display_args: &[String],
    api_key: Option<&EngineApiKey>,
) -> Vec<String> {
    let mut out = Vec::with_capacity(display_args.len());
    let mut iter = display_args.iter();
    while let Some(arg) = iter.next() {
        out.push(arg.clone());
        if arg == "--api-key"
            && let Some(val) = iter.next()
        {
            if val == REDACTED_API_KEY_PLACEHOLDER
                && let Some(key) = api_key
            {
                out.push(key.expose_secret().to_owned());
            } else {
                out.push(val.clone());
            }
        }
    }
    out
}

struct ManagerState {
    stop_requested: bool,
    active_kind: EngineKind,
    status: EngineStatus,
    child: Option<Child>,
    job_guard: Option<ProcessJobGuard>,
    pipe_readers: Option<PipeReaderHandles>,
    run_start_seq: u64,
    instance_lock: Option<InstanceLock>,
    active_binary: Option<PathBuf>,
    active_config: Option<EngineConfig>,
    active_supported_flags: Option<SupportedFlags>,
    active_options: Option<LifecycleOptions>,
    active_env_vars: Vec<(String, String)>,
    active_api_key: Option<EngineApiKey>,
    active_ollama_model: Option<String>,
    active_ollama_options: Option<OllamaModelOptions>,
    command_args: Vec<String>,
    omitted_flags: Vec<OmittedFlagWarning>,
    restart_attempts: u32,
    mlock_fallback_used: bool,
    idle_unload_suspended: bool,
    last_activity: Instant,
    last_note: Option<String>,
    last_note_code: Option<EngineNoteCode>,
    safety_warnings: Vec<SafetyWarning>,
    metrics_enabled: bool,
}

fn set_note(guard: &mut ManagerState, code: EngineNoteCode, note: impl Into<String>) {
    guard.last_note = Some(note.into());
    guard.last_note_code = Some(code);
}

fn clear_note(guard: &mut ManagerState) {
    guard.last_note = None;
    guard.last_note_code = None;
}

/// Thread-safe manager enforcing single-active-model lifecycle, Windows Job Object containment,
/// health checks, optional auto-restart, idle unloading, rotating logs, and Section 6.4 restoration.
pub struct EngineManager {
    paths: SpeediaPaths,
    logs: EngineLogStore,
    system_guard: Arc<SystemGuard>,
    state: Arc<Mutex<ManagerState>>,
    wake: Arc<Condvar>,
    lifecycle_lock: Mutex<()>,
    supervisor: Mutex<Option<JoinHandle<()>>>,
    probe_cache: Mutex<Option<CachedProbe>>,
    status_listener: Arc<Mutex<Option<StatusListener>>>,
    session_lock: Mutex<Option<InstanceLock>>,
}

impl std::fmt::Debug for EngineManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EngineManager")
            .field("paths", &self.paths)
            .finish()
    }
}

impl EngineManager {
    /// Creates a new [`EngineManager`] with a default [`SystemGuard`] for the current platform.
    pub fn new(paths: SpeediaPaths) -> Self {
        let guard = Arc::new(SystemGuard::new(
            paths.restore_journal_path(),
            Arc::from(current_platform()),
            false,
        ));
        Self::with_system_guard(paths, guard)
    }

    /// Creates a new [`EngineManager`] backed by an explicit [`SystemGuard`] (e.g., shared with Tauri or tests).
    pub fn with_system_guard(paths: SpeediaPaths, system_guard: Arc<SystemGuard>) -> Self {
        crate::download::ensure_rustls_provider();
        let log_path = paths.default_log_path();
        Self {
            paths,
            logs: EngineLogStore::new(log_path),
            system_guard,
            state: Arc::new(Mutex::new(ManagerState {
                stop_requested: false,
                active_kind: EngineKind::LlamaCpp,
                status: EngineStatus::Stopped,
                child: None,
                job_guard: None,
                pipe_readers: None,
                run_start_seq: 1,
                instance_lock: None,
                active_binary: None,
                active_config: None,
                active_supported_flags: None,
                active_options: None,
                active_env_vars: Vec::new(),
                active_api_key: None,
                active_ollama_model: None,
                active_ollama_options: None,
                command_args: Vec::new(),
                omitted_flags: Vec::new(),
                restart_attempts: 0,
                mlock_fallback_used: false,
                idle_unload_suspended: false,
                last_activity: Instant::now(),
                last_note: None,
                last_note_code: None,
                safety_warnings: Vec::new(),
                metrics_enabled: false,
            })),
            wake: Arc::new(Condvar::new()),
            lifecycle_lock: Mutex::new(()),
            supervisor: Mutex::new(None),
            probe_cache: Mutex::new(None),
            status_listener: Arc::new(Mutex::new(None)),
            session_lock: Mutex::new(None),
        }
    }

    /// Adopts a caller-owned cross-process [`InstanceLock`] (for example from `speedia-cli run`)
    /// so `start()` does not attempt to acquire a duplicate lock for the same data directory.
    pub fn adopt_instance_lock(&self, lock: InstanceLock) {
        if let Ok(mut guard) = self.session_lock.lock() {
            *guard = Some(lock);
        }
    }

    /// Returns the resolved [`SpeediaPaths`] used by this manager.
    pub fn paths(&self) -> &SpeediaPaths {
        &self.paths
    }

    /// Returns the [`SystemGuard`] coordinating reversible OS changes for this manager.
    pub fn system_guard(&self) -> &Arc<SystemGuard> {
        &self.system_guard
    }

    /// Registers a listener invoked whenever [`EngineRuntimeSnapshot`] changes.
    pub fn set_status_listener(&self, listener: StatusListener) {
        if let Ok(mut guard) = self.status_listener.lock() {
            *guard = Some(listener);
        }
    }

    /// Registers a listener invoked whenever a new engine log line is captured.
    pub fn set_log_listener(&self, listener: Arc<dyn Fn(&LogEntry) + Send + Sync>) {
        self.logs.set_listener(listener);
    }

    /// Returns buffered log entries with `seq >= since_seq`.
    pub fn logs_since(&self, since_seq: Option<u64>, limit: usize) -> LogSnapshot {
        self.logs.read_since(since_seq, limit)
    }

    /// Clears the in-memory log ring buffer.
    pub fn clear_log_buffer(&self) {
        self.logs.clear_buffer();
    }

    /// Probes `binary_path` (using a metadata-keyed cache) after verifying fail-closed approval.
    pub fn probe_cached(&self, binary_path: &Path) -> Result<EngineProbeResult, EngineError> {
        let approved = ApprovedEngineBinary::verify(&self.paths, binary_path)?;
        let meta = std::fs::metadata(approved.as_path()).map_err(|_| EngineError::NotFound {
            engine: binary_path.display().to_string(),
        })?;
        let file_len = meta.len();
        let modified = meta.modified().ok();

        if let Ok(guard) = self.probe_cache.lock()
            && let Some(cached) = guard.as_ref()
            && cached.path == binary_path
            && cached.file_len == file_len
            && cached.modified == modified
        {
            return Ok(cached.result.clone());
        }

        let probed = probe_llama_server_approved(&approved)?;
        if let Ok(mut guard) = self.probe_cache.lock() {
            *guard = Some(CachedProbe {
                path: binary_path.to_path_buf(),
                file_len,
                modified,
                result: probed.clone(),
            });
        }
        Ok(probed)
    }

    /// Previews the exact command line built for `(binary_path, config)` without starting it.
    pub fn preview_command(
        &self,
        binary_path: &Path,
        config: &EngineConfig,
    ) -> Result<speedia_core::engine_config::CommandBuildResult, EngineError> {
        let probe = self.probe_cached(binary_path)?;
        let bin_str = binary_path.to_string_lossy();
        build_command(&bin_str, config, Some(&probe.supported_flags))
            .map_err(|err| EngineError::InvalidConfig(err.to_string()))
    }

    /// Starts `llama-server` with `config`, cleanly stopping any previously active model first.
    pub fn start(
        &self,
        binary_path: &Path,
        config: EngineConfig,
        options: LifecycleOptions,
    ) -> Result<EngineRuntimeSnapshot, EngineError> {
        let _lifecycle = self
            .lifecycle_lock
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        self.start_locked(binary_path, config, options)
    }

    fn start_locked(
        &self,
        binary_path: &Path,
        config: EngineConfig,
        options: LifecycleOptions,
    ) -> Result<EngineRuntimeSnapshot, EngineError> {
        options.validate()?;
        let approved = ApprovedEngineBinary::verify(&self.paths, binary_path)?;
        config
            .validate()
            .map_err(|err| EngineError::InvalidConfig(err.to_string()))?;

        // Enforce single active model at a time.
        let _ = self.stop_locked();

        let has_session_lock = self
            .session_lock
            .lock()
            .map(|g| g.is_some())
            .unwrap_or(false);
        let run_instance_lock = if has_session_lock {
            None
        } else {
            Some(
                InstanceLock::try_acquire(&self.paths.config_dir)
                    .map_err(|err| EngineError::Runtime(err.to_string()))?,
            )
        };

        let probe = self.probe_cached(approved.as_path())?;
        let metrics_enabled = supported_flags_support_catalog_metrics(&probe.supported_flags);
        let mut launch_config = config;
        if metrics_enabled {
            launch_config.metrics = true;
        }
        let bin_str = approved.as_path().to_string_lossy().into_owned();
        let mut built = build_command(&bin_str, &launch_config, Some(&probe.supported_flags))
            .map_err(|err| EngineError::InvalidConfig(err.to_string()))?;

        if options.idle_timeout_secs.is_some()
            && probe.supported_flags.supports("--slots")
            && !built.args.iter().any(|a| a == "--slots")
        {
            built.args.push("--slots".to_owned());
        }

        ensure_loopback_port_available(&launch_config.host, launch_config.port)?;

        for omitted in &built.omitted_flags {
            self.logs.append(
                LogStream::System,
                format!(
                    "Omitted unsupported flag '{}' ({}): {}",
                    omitted.flag, omitted.param, omitted.reason
                ),
            );
        }

        let api_key = if options.require_api_key {
            if probe.supported_flags.supports("--api-key") {
                Some(EngineApiKey::generate()?)
            } else {
                self.logs.append(
                    LogStream::System,
                    "Warning: installed llama-server build does not advertise --api-key; starting without API key protection.",
                );
                None
            }
        } else {
            None
        };
        let (spawn_full_args, display_args) = append_api_key_args(&built.args, api_key.as_ref());

        let run_start_seq = self.logs.next_seq();
        let spawn_args = spawn_full_args.get(1..).unwrap_or(&[]);
        let (child, job_guard, pipe_readers) =
            spawn_server_process(&approved, spawn_args, &self.logs)?;
        let pid = child.id();

        self.logs.append(
            LogStream::System,
            format!(
                "Started llama-server (PID {pid}): {}",
                format_command_line(&display_args)
            ),
        );

        let tuning_options = options.system_tuning;
        {
            let mut guard = self
                .state
                .lock()
                .map_err(|_| EngineError::Runtime("engine manager mutex poisoned".to_owned()))?;
            guard.stop_requested = false;
            guard.active_kind = EngineKind::LlamaCpp;
            guard.status = EngineStatus::Starting;
            guard.child = Some(child);
            guard.job_guard = Some(job_guard);
            guard.pipe_readers = Some(pipe_readers);
            guard.run_start_seq = run_start_seq;
            guard.instance_lock = run_instance_lock;
            guard.active_binary = Some(binary_path.to_path_buf());
            guard.active_config = Some(launch_config);
            guard.active_supported_flags = Some(probe.supported_flags);
            guard.active_options = Some(options);
            guard.active_env_vars.clear();
            guard.active_api_key = api_key;
            guard.active_ollama_model = None;
            guard.active_ollama_options = None;
            guard.command_args = display_args;
            guard.omitted_flags = built.omitted_flags;
            guard.restart_attempts = 0;
            guard.mlock_fallback_used = false;
            guard.idle_unload_suspended = false;
            guard.last_activity = Instant::now();
            clear_note(&mut guard);
            guard.safety_warnings.clear();
            guard.metrics_enabled = metrics_enabled;
        }

        let outcome = self.system_guard.apply_for_engine(pid, &tuning_options);
        log_tuning_outcome(&self.logs, &outcome);
        if !outcome.warnings.is_empty()
            && let Ok(mut guard) = self.state.lock()
        {
            guard.safety_warnings = outcome.warnings;
        }

        let snap = self.snapshot();
        self.emit_status(&snap);

        self.spawn_supervisor();
        Ok(snap)
    }

    /// Starts a managed loopback `ollama serve` instance configured via verified `OLLAMA_*`
    /// environment variables, cleanly stopping any previously active engine first.
    pub fn start_ollama(
        &self,
        binary_path: &Path,
        config: EngineConfig,
        model_name: Option<String>,
        options: LifecycleOptions,
    ) -> Result<EngineRuntimeSnapshot, EngineError> {
        let _lifecycle = self
            .lifecycle_lock
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        self.start_ollama_locked(binary_path, config, model_name, options)
    }

    fn start_ollama_locked(
        &self,
        binary_path: &Path,
        config: EngineConfig,
        model_name: Option<String>,
        options: LifecycleOptions,
    ) -> Result<EngineRuntimeSnapshot, EngineError> {
        options.validate()?;
        let resolved_bin =
            resolve_ollama_binary(binary_path).ok_or_else(|| EngineError::NotFound {
                engine: binary_path.display().to_string(),
            })?;
        let bin_str = resolved_bin.to_string_lossy().into_owned();
        let built = build_ollama_env(
            &bin_str,
            &config,
            model_name.as_deref(),
            options.idle_timeout_secs,
        )?;

        // Enforce single active engine/model at a time across both llama.cpp and Ollama.
        let _ = self.stop_locked();

        let has_session_lock = self
            .session_lock
            .lock()
            .map(|g| g.is_some())
            .unwrap_or(false);
        let run_instance_lock = if has_session_lock {
            None
        } else {
            Some(
                InstanceLock::try_acquire(&self.paths.config_dir)
                    .map_err(|err| EngineError::Runtime(err.to_string()))?,
            )
        };

        ensure_loopback_port_available(&config.host, config.port)?;

        for omitted in &built.omitted_flags {
            self.logs.append(
                LogStream::System,
                format!(
                    "Ollama note '{}' ({}): {}",
                    omitted.flag, omitted.param, omitted.reason
                ),
            );
        }

        let run_start_seq = self.logs.next_seq();
        let spawn_args = built.args.get(1..).unwrap_or(&[]);
        let (child, job_guard, pipe_readers) =
            spawn_process_with_env(&resolved_bin, spawn_args, &built.env_vars, true, &self.logs)?;
        let pid = child.id();

        self.logs.append(
            LogStream::System,
            format!("Started ollama serve (PID {pid}): {}", built.command_line),
        );

        let tuning_options = options.system_tuning;
        {
            let mut guard = self
                .state
                .lock()
                .map_err(|_| EngineError::Runtime("engine manager mutex poisoned".to_owned()))?;
            guard.stop_requested = false;
            guard.active_kind = EngineKind::Ollama;
            guard.status = EngineStatus::Starting;
            guard.child = Some(child);
            guard.job_guard = Some(job_guard);
            guard.pipe_readers = Some(pipe_readers);
            guard.run_start_seq = run_start_seq;
            guard.instance_lock = run_instance_lock;
            guard.active_binary = Some(resolved_bin);
            guard.active_config = Some(config);
            guard.active_supported_flags = None;
            guard.active_options = Some(options);
            guard.active_env_vars = built.env_vars;
            guard.active_api_key = None;
            guard.active_ollama_model = built.model_name;
            guard.active_ollama_options = Some(built.request_options);
            guard.command_args = built.args;
            guard.omitted_flags = built.omitted_flags;
            guard.restart_attempts = 0;
            guard.mlock_fallback_used = false;
            guard.idle_unload_suspended = false;
            guard.last_activity = Instant::now();
            clear_note(&mut guard);
            guard.safety_warnings.clear();
            guard.metrics_enabled = false;
        }

        let outcome = self.system_guard.apply_for_engine(pid, &tuning_options);
        log_tuning_outcome(&self.logs, &outcome);
        if !outcome.warnings.is_empty()
            && let Ok(mut guard) = self.state.lock()
        {
            guard.safety_warnings = outcome.warnings;
        }

        let snap = self.snapshot();
        self.emit_status(&snap);

        self.spawn_supervisor();
        Ok(snap)
    }

    /// Cleanly stops any running engine process, waits for the supervisor thread to exit,
    /// and restores all reversible system changes via [`SystemGuard`].
    pub fn stop(&self) -> Result<EngineRuntimeSnapshot, EngineError> {
        let _lifecycle = self
            .lifecycle_lock
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        self.stop_locked()
    }

    /// Stops the active engine only if `check(active_kind, active_status)` returns `Ok(())`
    /// while holding the manager lifecycle lock (Decision D40 / H4-04).
    pub fn stop_if_allowed<F>(&self, check: F) -> Result<EngineRuntimeSnapshot, EngineError>
    where
        F: FnOnce(EngineKind, &EngineStatus) -> Result<(), String>,
    {
        let _lifecycle = self
            .lifecycle_lock
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let check_res = {
            let guard = self
                .state
                .lock()
                .map_err(|_| EngineError::Runtime("engine manager mutex poisoned".to_owned()))?;
            check(guard.active_kind, &guard.status)
        };
        if let Err(msg) = check_res {
            return Err(EngineError::Runtime(msg));
        }
        self.stop_locked()
    }

    fn stop_locked(&self) -> Result<EngineRuntimeSnapshot, EngineError> {
        let ollama_unload_target = {
            let Ok(mut guard) = self.state.lock() else {
                return Err(EngineError::Runtime(
                    "engine manager mutex poisoned".to_owned(),
                ));
            };
            let child_alive = {
                let state_ref = &mut *guard;
                state_ref.child.as_mut().is_some_and(|child| {
                    matches!(
                        poll_child_exit_and_cleanup(child, state_ref.job_guard.as_mut()),
                        Ok(None)
                    )
                })
            };
            if child_alive
                && guard.active_kind == EngineKind::Ollama
                && matches!(guard.status, EngineStatus::Running { .. })
                && let (Some(cfg), Some(model)) = (
                    guard.active_config.as_ref(),
                    guard.active_ollama_model.as_ref(),
                )
            {
                Some((cfg.host.clone(), cfg.port, model.clone()))
            } else {
                None
            }
        };
        if let Some((host, port, model)) = ollama_unload_target {
            let _ = unload_ollama_model(&host, port, &model, Duration::from_millis(400));
        }

        let proc_to_kill = {
            let Ok(mut guard) = self.state.lock() else {
                return Err(EngineError::Runtime(
                    "engine manager mutex poisoned".to_owned(),
                ));
            };
            guard.stop_requested = true;
            take_process_for_termination(&mut guard)
        };
        finish_process_termination(proc_to_kill);
        self.wake.notify_all();

        let previous_supervisor = self.supervisor.lock().ok().and_then(|mut g| g.take());
        if let Some(handle) = previous_supervisor {
            let _ = handle.join();
        }

        let restore_warnings = restore_and_log(&self.system_guard, &self.logs);

        {
            let Ok(mut guard) = self.state.lock() else {
                return Err(EngineError::Runtime(
                    "engine manager mutex poisoned".to_owned(),
                ));
            };
            guard.status = EngineStatus::Stopped;
            guard.instance_lock = None;
            guard.idle_unload_suspended = false;
            guard.metrics_enabled = false;
            guard.active_api_key = None;
            clear_note(&mut guard);
            guard.safety_warnings = restore_warnings;
        }

        let snap = self.snapshot();
        self.emit_status(&snap);
        Ok(snap)
    }

    /// Restarts the engine using the last active binary and configuration while refreshing
    /// current system-tuning preferences from [`SystemGuard`].
    pub fn restart(&self) -> Result<EngineRuntimeSnapshot, EngineError> {
        let _lifecycle = self
            .lifecycle_lock
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let (kind, binary, config, ollama_model, mut options) = {
            let guard = self
                .state
                .lock()
                .map_err(|_| EngineError::Runtime("engine manager mutex poisoned".to_owned()))?;
            let engine_label = match guard.active_kind {
                EngineKind::LlamaCpp => "llama_cpp",
                EngineKind::Ollama => "ollama",
            };
            let binary = guard
                .active_binary
                .clone()
                .ok_or_else(|| EngineError::NotRunning {
                    engine: engine_label.to_owned(),
                })?;
            let config = guard
                .active_config
                .clone()
                .ok_or_else(|| EngineError::NotRunning {
                    engine: engine_label.to_owned(),
                })?;
            let options = guard.active_options.clone().unwrap_or_default();
            (
                guard.active_kind,
                binary,
                config,
                guard.active_ollama_model.clone(),
                options,
            )
        };

        options.system_tuning = self.system_guard.current_tuning_options();
        match kind {
            EngineKind::LlamaCpp => {
                self.logs
                    .append(LogStream::System, "Restarting llama-server...");
                self.start_locked(&binary, config, options)
            }
            EngineKind::Ollama => {
                self.logs
                    .append(LogStream::System, "Restarting ollama serve...");
                self.start_ollama_locked(&binary, config, ollama_model, options)
            }
        }
    }

    /// Restarts the engine using the last active binary and configuration with fresh `options`.
    pub fn restart_with_options(
        &self,
        options: LifecycleOptions,
    ) -> Result<EngineRuntimeSnapshot, EngineError> {
        let _lifecycle = self
            .lifecycle_lock
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let (kind, binary, config, ollama_model) = {
            let guard = self
                .state
                .lock()
                .map_err(|_| EngineError::Runtime("engine manager mutex poisoned".to_owned()))?;
            let engine_label = match guard.active_kind {
                EngineKind::LlamaCpp => "llama_cpp",
                EngineKind::Ollama => "ollama",
            };
            let binary = guard
                .active_binary
                .clone()
                .ok_or_else(|| EngineError::NotRunning {
                    engine: engine_label.to_owned(),
                })?;
            let config = guard
                .active_config
                .clone()
                .ok_or_else(|| EngineError::NotRunning {
                    engine: engine_label.to_owned(),
                })?;
            (
                guard.active_kind,
                binary,
                config,
                guard.active_ollama_model.clone(),
            )
        };

        match kind {
            EngineKind::LlamaCpp => {
                self.logs
                    .append(LogStream::System, "Restarting llama-server...");
                self.start_locked(&binary, config, options)
            }
            EngineKind::Ollama => {
                self.logs
                    .append(LogStream::System, "Restarting ollama serve...");
                self.start_ollama_locked(&binary, config, ollama_model, options)
            }
        }
    }

    /// Resets the inactivity timer (for example when inference activity is detected).
    pub fn record_activity(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.last_activity = Instant::now();
        }
    }

    /// Returns the ephemeral API key for the active `llama-server` session, if enabled (SPD-01).
    ///
    /// Intended strictly for trusted internal consumers (telemetry sampler, local chat proxy,
    /// and desktop-only IPC copy action). Never log or serialize over unauthenticated HTTP.
    pub fn active_api_key(&self) -> Option<String> {
        self.state.lock().ok().and_then(|guard| {
            guard
                .active_api_key
                .as_ref()
                .map(|k| k.expose_secret().to_owned())
        })
    }

    /// Returns a point-in-time [`EngineRuntimeSnapshot`] for UI/CLI polling.
    pub fn snapshot(&self) -> EngineRuntimeSnapshot {
        let Ok(guard) = self.state.lock() else {
            return EngineRuntimeSnapshot {
                engine_kind: EngineKind::LlamaCpp,
                status: EngineStatus::Failed {
                    reason: "engine manager mutex poisoned".to_owned(),
                },
                binary_path: None,
                active_model: None,
                endpoint: None,
                pid: None,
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
                log_file_path: self.logs.log_file_path(),
                safety_warnings: Vec::new(),
                metrics_enabled: false,
                api_key_protected: false,
            };
        };
        build_snapshot_from_state(&guard, self.logs.log_file_path())
    }

    fn emit_status(&self, snap: &EngineRuntimeSnapshot) {
        let cb = self
            .status_listener
            .lock()
            .ok()
            .and_then(|g| g.as_ref().cloned());
        if let Some(cb) = cb {
            cb(snap);
        }
    }

    fn spawn_supervisor(&self) {
        // Defensively join any previously stored supervisor handle so two supervisors can never overlap.
        let previous = self.supervisor.lock().ok().and_then(|mut g| g.take());
        if let Some(prev) = previous {
            let _ = prev.join();
        }

        let paths = self.paths.clone();
        let state = Arc::clone(&self.state);
        let wake = Arc::clone(&self.wake);
        let logs = self.logs.clone();
        let system_guard = Arc::clone(&self.system_guard);
        let status_listener = Arc::clone(&self.status_listener);

        let handle = std::thread::spawn(move || {
            supervisor_loop(paths, state, wake, logs, system_guard, status_listener);
        });

        if let Ok(mut sup_guard) = self.supervisor.lock() {
            *sup_guard = Some(handle);
        }
    }
}

impl Drop for EngineManager {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

struct ClearInstanceLockOnExit {
    state: Arc<Mutex<ManagerState>>,
}

impl Drop for ClearInstanceLockOnExit {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.instance_lock = None;
        }
    }
}

fn emit_status_snapshot(
    status_listener: &Arc<Mutex<Option<StatusListener>>>,
    snap: &EngineRuntimeSnapshot,
) {
    let cb = status_listener
        .lock()
        .ok()
        .and_then(|g| g.as_ref().cloned());
    if let Some(cb) = cb {
        cb(snap);
    }
}

fn supervisor_loop(
    paths: SpeediaPaths,
    state: Arc<Mutex<ManagerState>>,
    wake: Arc<Condvar>,
    logs: EngineLogStore,
    system_guard: Arc<SystemGuard>,
    status_listener: Arc<Mutex<Option<StatusListener>>>,
) {
    crate::download::ensure_rustls_provider();
    let _release_instance_lock = ClearInstanceLockOnExit {
        state: Arc::clone(&state),
    };
    let http_client = crate::loopback_http::build_loopback_http_client(None).ok();

    let mut last_health_check: Option<Instant> = None;
    let mut last_slots_check: Option<Instant> = None;
    let mut phase_started = Instant::now();
    let mut consecutive_slots_unavailable: u32 = 0;
    let mut idle_unload_suspended = false;

    loop {
        let (
            stop_requested,
            active_kind,
            status,
            host,
            port,
            startup_timeout_secs,
            idle_timeout_secs,
            auto_restart,
            system_tuning,
            child_exit,
            pid,
        ) = {
            let Ok(mut guard) = state.lock() else {
                return;
            };
            if guard.stop_requested {
                return;
            }
            let pid = guard.child.as_ref().map(Child::id);
            let child_exit = {
                let state_ref = &mut *guard;
                if let Some(child) = state_ref.child.as_mut() {
                    poll_child_exit_and_cleanup(child, state_ref.job_guard.as_mut())
                        .ok()
                        .flatten()
                } else {
                    None
                }
            };
            let (host, port) = guard
                .active_config
                .as_ref()
                .map(|c| (c.host.clone(), c.port))
                .unwrap_or_else(|| ("127.0.0.1".to_owned(), 8080));
            let opts = guard.active_options.clone().unwrap_or_default();
            (
                guard.stop_requested,
                guard.active_kind,
                guard.status.clone(),
                host,
                port,
                opts.startup_timeout_secs,
                opts.idle_timeout_secs,
                opts.auto_restart,
                opts.system_tuning,
                child_exit,
                pid,
            )
        };

        if stop_requested {
            return;
        }

        let engine_proc_name = match active_kind {
            EngineKind::LlamaCpp => "llama-server",
            EngineKind::Ollama => "ollama serve",
        };

        if let Some(exit_status) = child_exit {
            let reason = format!("{engine_proc_name} exited unexpectedly ({exit_status})");
            logs.append(LogStream::System, &reason);

            let (mlock_candidate, mut pipe_readers, run_start_seq) = {
                let Ok(mut guard) = state.lock() else {
                    return;
                };
                let readers = guard.pipe_readers.take();
                let start_seq = guard.run_start_seq;
                let candidate = if active_kind == EngineKind::LlamaCpp
                    && !guard.stop_requested
                    && !guard.mlock_fallback_used
                    && guard.active_config.as_ref().is_some_and(|c| c.mlock)
                {
                    guard
                        .active_binary
                        .clone()
                        .zip(guard.active_config.clone())
                        .map(|(bin, cfg)| {
                            (
                                bin,
                                cfg,
                                guard.active_supported_flags.clone(),
                                guard.active_api_key.clone(),
                            )
                        })
                } else {
                    None
                };
                (candidate, readers, start_seq)
            };

            if let Some(mut readers) = pipe_readers.take() {
                // Deterministically wait for stdout/stderr readers to drain to EOF before scanning
                // this process run's logs (bounded so an inherited pipe handle cannot hang forever).
                readers.join_with_timeout(Duration::from_millis(500));
            }

            if let Some((bin, mut fallback_cfg, supported_flags, api_key)) = mlock_candidate {
                let stopped_during_wait = state.lock().map(|g| g.stop_requested).unwrap_or(true);
                if stopped_during_wait {
                    return;
                }
                if recent_logs_indicate_mlock_failure(&logs, run_start_seq) {
                    fallback_cfg.mlock = false;
                    let bin_str = bin.to_string_lossy().into_owned();
                    if let Ok(approved_bin) = ApprovedEngineBinary::verify(&paths, &bin)
                        && let Ok(mut built) =
                            build_command(&bin_str, &fallback_cfg, supported_flags.as_ref())
                    {
                        if idle_timeout_secs.is_some()
                            && supported_flags
                                .as_ref()
                                .is_some_and(|f| f.supports("--slots"))
                            && !built.args.iter().any(|a| a == "--slots")
                        {
                            built.args.push("--slots".to_owned());
                        }
                        let (spawn_full_args, display_args) =
                            append_api_key_args(&built.args, api_key.as_ref());
                        let retry_start_seq = logs.next_seq();
                        if let Some((_, args)) = spawn_full_args.split_first()
                            && let Ok((mut new_child, mut new_job, mut new_readers)) =
                                spawn_server_process(&approved_bin, args, &logs)
                        {
                            let new_pid = new_child.id();
                            let Ok(guard) = state.lock() else {
                                terminate_child_and_guard(&mut new_child, Some(&mut new_job));
                                new_readers.join_with_timeout(Duration::from_millis(200));
                                return;
                            };
                            if guard.stop_requested {
                                terminate_child_and_guard(&mut new_child, Some(&mut new_job));
                                new_readers.join_with_timeout(Duration::from_millis(200));
                                return;
                            }
                            drop(guard);

                            let mut prio_warnings =
                                system_guard.update_engine_process(pid, new_pid, &system_tuning);
                            let mlock_warning = SafetyWarning {
                                code: SafetyWarningCode::MlockFallback,
                                message: "mlock failed (insufficient permissions or working set limit); continuing without mlock.".to_owned(),
                            };
                            system_guard.record_runtime_warning(mlock_warning.clone());
                            logs.append(
                                LogStream::System,
                                format!("{} (respawned PID {new_pid})", mlock_warning.message),
                            );

                            let snap = {
                                let Ok(mut guard) = state.lock() else {
                                    terminate_child_and_guard(&mut new_child, Some(&mut new_job));
                                    new_readers.join_with_timeout(Duration::from_millis(200));
                                    return;
                                };
                                if guard.stop_requested {
                                    terminate_child_and_guard(&mut new_child, Some(&mut new_job));
                                    new_readers.join_with_timeout(Duration::from_millis(200));
                                    return;
                                }
                                guard.child = Some(new_child);
                                guard.job_guard = Some(new_job);
                                guard.pipe_readers = Some(new_readers);
                                guard.run_start_seq = retry_start_seq;
                                guard.active_config = Some(fallback_cfg);
                                guard.command_args = display_args;
                                guard.omitted_flags = built.omitted_flags;
                                guard.mlock_fallback_used = true;
                                guard.idle_unload_suspended = false;
                                guard.status = EngineStatus::Starting;
                                guard.last_activity = Instant::now();
                                set_note(
                                    &mut guard,
                                    EngineNoteCode::RetryingWithoutMlock,
                                    "Retrying without --mlock",
                                );
                                guard.safety_warnings.push(mlock_warning);
                                guard.safety_warnings.append(&mut prio_warnings);
                                phase_started = Instant::now();
                                last_health_check = None;
                                last_slots_check = None;
                                consecutive_slots_unavailable = 0;
                                idle_unload_suspended = false;
                                build_snapshot_from_state(&guard, logs.log_file_path())
                            };
                            emit_status_snapshot(&status_listener, &snap);
                            continue;
                        }
                    }
                }
            }

            let (should_restart, restart_snap) = {
                let Ok(mut guard) = state.lock() else {
                    return;
                };
                guard.child = None;
                guard.job_guard = None;
                if !guard.stop_requested
                    && auto_restart.enabled
                    && guard.restart_attempts < auto_restart.max_attempts
                {
                    guard.restart_attempts += 1;
                    guard.status = EngineStatus::Starting;
                    let attempt = guard.restart_attempts;
                    let max_attempts = auto_restart.max_attempts;
                    set_note(
                        &mut guard,
                        EngineNoteCode::AutoRestarting {
                            attempt,
                            max_attempts,
                        },
                        format!("Restarting automatically (attempt {attempt}/{max_attempts})"),
                    );
                    (
                        true,
                        Some(build_snapshot_from_state(&guard, logs.log_file_path())),
                    )
                } else {
                    (false, None)
                }
            };
            if let Some(snap) = restart_snap {
                emit_status_snapshot(&status_listener, &snap);
            }

            if !should_restart {
                let restore_warnings = restore_and_log(&system_guard, &logs);
                let failed_snap = state.lock().ok().and_then(|mut guard| {
                    if guard.stop_requested {
                        return None;
                    }
                    guard.status = EngineStatus::Failed { reason };
                    guard.safety_warnings.extend(restore_warnings);
                    Some(build_snapshot_from_state(&guard, logs.log_file_path()))
                });
                if let Some(snap) = failed_snap {
                    emit_status_snapshot(&status_listener, &snap);
                }
                return;
            }

            // Backoff sleep, interruptible by stop().
            let backoff = Duration::from_millis(auto_restart.backoff_ms.max(50));
            {
                let Ok(guard) = state.lock() else {
                    return;
                };
                let (guard, _) = wake
                    .wait_timeout(guard, backoff)
                    .unwrap_or_else(|e| e.into_inner());
                if guard.stop_requested {
                    return;
                }
            }

            let respawn_inputs = {
                let Ok(guard) = state.lock() else {
                    return;
                };
                if guard.stop_requested {
                    return;
                }
                match (&guard.active_binary, guard.command_args.split_first()) {
                    (Some(bin), Some((_, args))) => Ok((
                        guard.active_kind,
                        bin.clone(),
                        materialize_redacted_api_key_args(args, guard.active_api_key.as_ref()),
                        guard.active_env_vars.clone(),
                    )),
                    _ => Err(EngineError::Runtime(
                        "missing launch config for auto-restart".to_owned(),
                    )),
                }
            };

            let respawn_start_seq = logs.next_seq();
            let respawn_result = ensure_loopback_port_available(&host, port).and_then(|()| {
                respawn_inputs.and_then(|(kind, bin, args, env_vars)| match kind {
                    EngineKind::LlamaCpp => ApprovedEngineBinary::verify(&paths, &bin)
                        .and_then(|approved| spawn_server_process(&approved, &args, &logs)),
                    EngineKind::Ollama => resolve_ollama_binary(&bin)
                        .ok_or_else(|| EngineError::NotFound {
                            engine: bin.display().to_string(),
                        })
                        .and_then(|resolved| {
                            spawn_process_with_env(&resolved, &args, &env_vars, true, &logs)
                        }),
                })
            });

            match respawn_result {
                Ok((mut new_child, mut new_job, mut new_readers)) => {
                    let new_pid = new_child.id();
                    if state.lock().map(|g| g.stop_requested).unwrap_or(true) {
                        terminate_child_and_guard(&mut new_child, Some(&mut new_job));
                        new_readers.join_with_timeout(Duration::from_millis(200));
                        return;
                    }
                    logs.append(
                        LogStream::System,
                        format!("Respawned {engine_proc_name} (PID {new_pid})"),
                    );
                    let mut prio_warnings =
                        system_guard.update_engine_process(pid, new_pid, &system_tuning);
                    let respawn_snap = {
                        let Ok(mut guard) = state.lock() else {
                            terminate_child_and_guard(&mut new_child, Some(&mut new_job));
                            new_readers.join_with_timeout(Duration::from_millis(200));
                            return;
                        };
                        if guard.stop_requested {
                            terminate_child_and_guard(&mut new_child, Some(&mut new_job));
                            new_readers.join_with_timeout(Duration::from_millis(200));
                            return;
                        }
                        guard.child = Some(new_child);
                        guard.job_guard = Some(new_job);
                        guard.pipe_readers = Some(new_readers);
                        guard.run_start_seq = respawn_start_seq;
                        guard.last_activity = Instant::now();
                        guard.safety_warnings.append(&mut prio_warnings);
                        phase_started = Instant::now();
                        last_health_check = None;
                        last_slots_check = None;
                        build_snapshot_from_state(&guard, logs.log_file_path())
                    };
                    emit_status_snapshot(&status_listener, &respawn_snap);
                }
                Err(err) => {
                    let restore_warnings = restore_and_log(&system_guard, &logs);
                    let failed_snap = state.lock().ok().and_then(|mut guard| {
                        if guard.stop_requested {
                            return None;
                        }
                        guard.status = EngineStatus::Failed {
                            reason: format!("auto-restart failed: {err}"),
                        };
                        guard.safety_warnings.extend(restore_warnings);
                        Some(build_snapshot_from_state(&guard, logs.log_file_path()))
                    });
                    if let Some(snap) = failed_snap {
                        emit_status_snapshot(&status_listener, &snap);
                    }
                    return;
                }
            }
            continue;
        }

        match status {
            EngineStatus::Starting => {
                if phase_started.elapsed() > Duration::from_secs(startup_timeout_secs) {
                    let reason = format!(
                        "{engine_proc_name} failed to become healthy within {startup_timeout_secs}s"
                    );
                    logs.append(LogStream::System, &reason);
                    let proc_to_kill = state
                        .lock()
                        .ok()
                        .map(|mut guard| take_process_for_termination(&mut guard));
                    if let Some(proc_to_kill) = proc_to_kill {
                        finish_process_termination(proc_to_kill);
                    }
                    let restore_warnings = restore_and_log(&system_guard, &logs);
                    let failed_snap = state.lock().ok().and_then(|mut guard| {
                        if guard.stop_requested {
                            return None;
                        }
                        guard.status = EngineStatus::Failed { reason };
                        guard.safety_warnings.extend(restore_warnings);
                        Some(build_snapshot_from_state(&guard, logs.log_file_path()))
                    });
                    if let Some(snap) = failed_snap {
                        emit_status_snapshot(&status_listener, &snap);
                    }
                    return;
                }

                if is_poll_due(last_health_check, Duration::from_millis(150)) {
                    last_health_check = Some(Instant::now());
                    let api_key_opt = state.lock().ok().and_then(|g| {
                        g.active_api_key
                            .as_ref()
                            .map(|k| k.expose_secret().to_owned())
                    });
                    let health = match (active_kind, http_client.as_ref()) {
                        (EngineKind::LlamaCpp, Some(client)) => check_llama_health_with_client(
                            client,
                            &host,
                            port,
                            Duration::from_millis(500),
                            api_key_opt.as_deref(),
                        ),
                        (EngineKind::LlamaCpp, None) => {
                            check_llama_health(&host, port, Duration::from_millis(500))
                        }
                        (EngineKind::Ollama, Some(client)) => check_ollama_health_with_client(
                            client,
                            &host,
                            port,
                            Duration::from_millis(500),
                        ),
                        (EngineKind::Ollama, None) => crate::ollama::check_ollama_health(
                            &host,
                            port,
                            Duration::from_millis(500),
                        ),
                    };
                    if let HealthCheckResult::Ready = health {
                        let mut preload_failure: Option<(String, String)> = None;
                        let mut child_dead_before_ready = false;
                        if active_kind == EngineKind::Ollama {
                            let preload_req = state.lock().ok().and_then(|mut guard| {
                                if guard.stop_requested {
                                    return None;
                                }
                                let child_alive = {
                                    let state_ref = &mut *guard;
                                    state_ref.child.as_mut().is_some_and(|child| {
                                        matches!(
                                            poll_child_exit_and_cleanup(
                                                child,
                                                state_ref.job_guard.as_mut()
                                            ),
                                            Ok(None)
                                        )
                                    })
                                };
                                if !child_alive {
                                    child_dead_before_ready = true;
                                    return None;
                                }
                                guard.active_ollama_model.clone().map(|m| {
                                    (
                                        m,
                                        guard.active_ollama_options.clone().unwrap_or_default(),
                                        guard
                                            .active_options
                                            .as_ref()
                                            .and_then(|o| o.idle_timeout_secs)
                                            .map(|s| format!("{s}s")),
                                    )
                                })
                            });
                            if child_dead_before_ready {
                                // Skip preload & Running transition so next loop iteration handles
                                // our dead child instead of adopting a foreign Ollama on this port.
                                continue;
                            }
                            if let Some((model, opts, keep_alive)) = preload_req {
                                let remaining_timeout = Duration::from_secs(startup_timeout_secs)
                                    .saturating_sub(phase_started.elapsed())
                                    .max(Duration::from_secs(5));
                                logs.append(
                                    LogStream::System,
                                    format!("Loading Ollama model '{model}'..."),
                                );
                                match preload_ollama_model(
                                    &host,
                                    port,
                                    &model,
                                    &opts,
                                    keep_alive.as_deref(),
                                    remaining_timeout,
                                ) {
                                    Ok(()) => {
                                        logs.append(
                                            LogStream::System,
                                            format!("Ollama model '{model}' loaded and ready."),
                                        );
                                    }
                                    Err(err) => {
                                        let msg = format!("Ollama model preload warning: {err}");
                                        logs.append(LogStream::System, &msg);
                                        preload_failure = Some((model, msg));
                                    }
                                }
                            }
                        }
                        let ready_snap = state.lock().ok().and_then(|mut guard| {
                            if guard.stop_requested {
                                return None;
                            }
                            let endpoint = format_endpoint(&host, port);
                            guard.status = EngineStatus::Running { pid, endpoint };
                            guard.last_activity = Instant::now();
                            if let Some((model, msg)) = preload_failure {
                                guard.active_ollama_model = None;
                                set_note(
                                    &mut guard,
                                    EngineNoteCode::OllamaPreloadFailed { model },
                                    msg,
                                );
                            } else {
                                clear_note(&mut guard);
                            }
                            Some(build_snapshot_from_state(&guard, logs.log_file_path()))
                        });
                        if let Some(snap) = ready_snap {
                            logs.append(
                                LogStream::System,
                                format!("Engine healthy at {}", format_endpoint(&host, port)),
                            );
                            emit_status_snapshot(&status_listener, &snap);
                        }
                    }
                }
            }
            EngineStatus::Running { .. } | EngineStatus::Unhealthy { .. } => {
                if active_kind == EngineKind::LlamaCpp
                    && let Some(idle_secs) = idle_timeout_secs
                    && !idle_unload_suspended
                {
                    if is_poll_due(last_slots_check, Duration::from_millis(500)) {
                        last_slots_check = Some(Instant::now());
                        let api_key_opt = state.lock().ok().and_then(|g| {
                            g.active_api_key
                                .as_ref()
                                .map(|k| k.expose_secret().to_owned())
                        });
                        let slots_poll = match http_client.as_ref() {
                            Some(client) => poll_llama_slots_with_client(
                                client,
                                &host,
                                port,
                                api_key_opt.as_deref(),
                            ),
                            None => poll_llama_slots(&host, port),
                        };
                        match slots_poll {
                            SlotsPollResult::Busy => {
                                consecutive_slots_unavailable = 0;
                                if let Ok(mut guard) = state.lock() {
                                    guard.last_activity = Instant::now();
                                }
                            }
                            SlotsPollResult::Idle => {
                                consecutive_slots_unavailable = 0;
                            }
                            SlotsPollResult::Unavailable(code) => {
                                consecutive_slots_unavailable =
                                    consecutive_slots_unavailable.saturating_add(1);
                                if consecutive_slots_unavailable >= 2 {
                                    idle_unload_suspended = true;
                                    let note = format!(
                                        "Automatic idle unload suspended: /slots endpoint returned HTTP {code} (cannot verify active inference)."
                                    );
                                    logs.append(LogStream::System, &note);
                                    let suspended_snap = state.lock().ok().and_then(|mut guard| {
                                        if guard.stop_requested {
                                            return None;
                                        }
                                        guard.idle_unload_suspended = true;
                                        set_note(
                                            &mut guard,
                                            EngineNoteCode::IdleUnloadSuspendedSlotsHttp {
                                                status_code: code,
                                            },
                                            note,
                                        );
                                        Some(build_snapshot_from_state(
                                            &guard,
                                            logs.log_file_path(),
                                        ))
                                    });
                                    if let Some(snap) = suspended_snap {
                                        emit_status_snapshot(&status_listener, &snap);
                                    }
                                }
                            }
                            SlotsPollResult::TransientError => {}
                        }
                    }

                    if !idle_unload_suspended {
                        let idle_expired = {
                            let Ok(guard) = state.lock() else {
                                return;
                            };
                            guard.last_activity.elapsed() >= Duration::from_secs(idle_secs)
                        };

                        if idle_expired {
                            logs.append(
                                LogStream::System,
                                format!(
                                    "Inactivity timeout ({idle_secs}s) reached; unloading active model."
                                ),
                            );
                            let proc_to_kill = state
                                .lock()
                                .ok()
                                .map(|mut guard| take_process_for_termination(&mut guard));
                            if let Some(proc_to_kill) = proc_to_kill {
                                finish_process_termination(proc_to_kill);
                            }
                            let restore_warnings = restore_and_log(&system_guard, &logs);
                            let stopped_snap = state.lock().ok().and_then(|mut guard| {
                                if guard.stop_requested {
                                    return None;
                                }
                                guard.status = EngineStatus::Stopped;
                                set_note(
                                    &mut guard,
                                    EngineNoteCode::UnloadedDueToInactivity,
                                    "Unloaded due to inactivity",
                                );
                                guard.safety_warnings.extend(restore_warnings);
                                Some(build_snapshot_from_state(&guard, logs.log_file_path()))
                            });
                            if let Some(snap) = stopped_snap {
                                emit_status_snapshot(&status_listener, &snap);
                            }
                            return;
                        }
                    }
                }

                if is_poll_due(last_health_check, Duration::from_secs(2)) {
                    last_health_check = Some(Instant::now());
                    let api_key_opt = state.lock().ok().and_then(|g| {
                        g.active_api_key
                            .as_ref()
                            .map(|k| k.expose_secret().to_owned())
                    });
                    let health = match (active_kind, http_client.as_ref()) {
                        (EngineKind::LlamaCpp, Some(client)) => check_llama_health_with_client(
                            client,
                            &host,
                            port,
                            Duration::from_millis(800),
                            api_key_opt.as_deref(),
                        ),
                        (EngineKind::LlamaCpp, None) => {
                            check_llama_health(&host, port, Duration::from_millis(800))
                        }
                        (EngineKind::Ollama, Some(client)) => check_ollama_health_with_client(
                            client,
                            &host,
                            port,
                            Duration::from_millis(800),
                        ),
                        (EngineKind::Ollama, None) => crate::ollama::check_ollama_health(
                            &host,
                            port,
                            Duration::from_millis(800),
                        ),
                    };
                    let changed_snap = state.lock().ok().and_then(|mut guard| {
                        if guard.stop_requested {
                            return None;
                        }
                        match health {
                            HealthCheckResult::Ready => {
                                if !matches!(guard.status, EngineStatus::Running { .. }) {
                                    guard.status = EngineStatus::Running {
                                        pid,
                                        endpoint: format_endpoint(&host, port),
                                    };
                                    Some(build_snapshot_from_state(&guard, logs.log_file_path()))
                                } else {
                                    None
                                }
                            }
                            HealthCheckResult::Loading { message } => {
                                if !matches!(guard.status, EngineStatus::Unhealthy { .. }) {
                                    guard.status = EngineStatus::Unhealthy { reason: message };
                                    Some(build_snapshot_from_state(&guard, logs.log_file_path()))
                                } else {
                                    None
                                }
                            }
                            HealthCheckResult::Unhealthy { reason } => {
                                if !matches!(guard.status, EngineStatus::Unhealthy { .. }) {
                                    guard.status = EngineStatus::Unhealthy { reason };
                                    Some(build_snapshot_from_state(&guard, logs.log_file_path()))
                                } else {
                                    None
                                }
                            }
                        }
                    });
                    if let Some(snap) = changed_snap {
                        emit_status_snapshot(&status_listener, &snap);
                    }
                }
            }
            EngineStatus::Stopped | EngineStatus::Failed { .. } => return,
        }

        if let Ok(guard) = state.lock() {
            let _ = wake.wait_timeout(guard, Duration::from_millis(200));
        }
    }
}

fn ensure_loopback_port_available(host: &str, port: u16) -> Result<(), EngineError> {
    match std::net::TcpListener::bind((host, port)) {
        Ok(listener) => {
            drop(listener);
            Ok(())
        }
        Err(err) => Err(EngineError::Runtime(format!(
            "TCP port {host}:{port} is already in use or cannot be bound ({err}); choose another port or stop the conflicting process."
        ))),
    }
}

fn spawn_server_process(
    binary: &ApprovedEngineBinary,
    args: &[String],
    logs: &EngineLogStore,
) -> Result<(Child, ProcessJobGuard, PipeReaderHandles), EngineError> {
    spawn_process_with_env(binary.as_path(), args, &[], false, logs)
}

fn spawn_process_with_env(
    binary_path: &Path,
    args: &[String],
    env_vars: &[(String, String)],
    strip_ollama_env: bool,
    logs: &EngineLogStore,
) -> Result<(Child, ProcessJobGuard, PipeReaderHandles), EngineError> {
    let mut cmd = Command::new(binary_path);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if strip_ollama_env {
        for (k, _) in std::env::vars_os() {
            if crate::ollama::should_strip_inherited_ollama_env(&k) {
                cmd.env_remove(k);
            }
        }
    }
    for (k, v) in env_vars {
        cmd.env(k, v);
    }

    if let Some(parent) = binary_path.parent()
        && !parent.as_os_str().is_empty()
    {
        cmd.current_dir(parent);
    }
    configure_background_command(&mut cmd);

    let (mut child, job_guard) = ProcessJobGuard::spawn_attached(&mut cmd).map_err(|err| {
        EngineError::Runtime(format!(
            "failed to spawn '{}' inside process containment: {err}",
            binary_path.display()
        ))
    })?;

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let pipe_readers = spawn_pipe_readers(stdout, stderr, logs.clone());

    Ok((child, job_guard, pipe_readers))
}

fn take_process_for_termination(
    guard: &mut ManagerState,
) -> (
    Option<Child>,
    Option<ProcessJobGuard>,
    Option<PipeReaderHandles>,
) {
    (
        guard.child.take(),
        guard.job_guard.take(),
        guard.pipe_readers.take(),
    )
}

fn finish_process_termination(
    (child, mut job_guard, pipe_readers): (
        Option<Child>,
        Option<ProcessJobGuard>,
        Option<PipeReaderHandles>,
    ),
) {
    if let Some(mut child) = child {
        // Terminate and disarm the process group / Job Object before reaping the child PID
        // so Unix cannot recycle the PGID before `kill(-pgid)` executes (H5-01).
        terminate_child_and_guard(&mut child, job_guard.as_mut());
    } else if let Some(guard) = job_guard.as_mut() {
        guard.terminate_and_disarm();
    }
    drop(job_guard);
    if let Some(mut readers) = pipe_readers {
        readers.join_with_timeout(Duration::from_millis(200));
    }
}

fn build_snapshot_from_state(
    guard: &ManagerState,
    log_file_path: PathBuf,
) -> EngineRuntimeSnapshot {
    let opts = guard.active_options.as_ref();
    let idle_timeout_secs = opts.and_then(|o| o.idle_timeout_secs);
    let idle_remaining_secs =
        if guard.active_kind == EngineKind::Ollama || guard.idle_unload_suspended {
            None
        } else {
            match (&guard.status, idle_timeout_secs) {
                (EngineStatus::Running { .. }, Some(timeout)) => {
                    let elapsed = guard.last_activity.elapsed().as_secs();
                    Some(timeout.saturating_sub(elapsed))
                }
                _ => None,
            }
        };

    let endpoint = guard
        .active_config
        .as_ref()
        .map(|c| format_endpoint(&c.host, c.port));

    let active_model = match guard.active_kind {
        EngineKind::LlamaCpp => guard
            .active_config
            .as_ref()
            .map(|c| PathBuf::from(&c.model_path)),
        EngineKind::Ollama => guard.active_ollama_model.as_ref().map(PathBuf::from),
    };

    let command_line = if guard.command_args.is_empty() {
        None
    } else {
        match guard.active_kind {
            EngineKind::LlamaCpp => Some(format_command_line(&guard.command_args)),
            EngineKind::Ollama => Some(format_ollama_command_preview(
                &guard.command_args,
                &guard.active_env_vars,
            )),
        }
    };

    EngineRuntimeSnapshot {
        engine_kind: guard.active_kind,
        status: guard.status.clone(),
        binary_path: guard.active_binary.clone(),
        active_model,
        endpoint,
        pid: guard.child.as_ref().map(Child::id),
        command_args: guard.command_args.clone(),
        env_vars: guard.active_env_vars.clone(),
        command_line,
        omitted_flags: guard.omitted_flags.clone(),
        restart_attempts: guard.restart_attempts,
        max_restart_attempts: opts.map_or(0, |o| o.auto_restart.max_attempts),
        auto_restart_enabled: opts.is_some_and(|o| o.auto_restart.enabled),
        idle_timeout_secs,
        idle_remaining_secs,
        last_note: guard.last_note.clone(),
        last_note_code: guard.last_note_code.clone(),
        log_file_path,
        safety_warnings: guard.safety_warnings.clone(),
        metrics_enabled: guard.metrics_enabled,
        api_key_protected: guard.active_api_key.is_some(),
    }
}

fn supported_flags_support_catalog_metrics(supported: &SupportedFlags) -> bool {
    let Some(spec) = ParamCatalog::default_catalog().get("metrics") else {
        return false;
    };
    supported.supports(&spec.flag) || spec.aliases.iter().any(|alias| supported.supports(alias))
}

fn log_tuning_outcome(logs: &EngineLogStore, outcome: &SystemTuningOutcome) {
    if let Some(plan) = &outcome.applied_power_plan {
        logs.append(
            LogStream::System,
            format!("Power plan: {} ({})", plan.name, plan.id),
        );
    }
    if let Some(prio) = outcome.applied_priority {
        logs.append(
            LogStream::System,
            format!("Engine process priority: {prio}"),
        );
    }
    for rec in &outcome.dry_run_records {
        logs.append(LogStream::System, &rec.description);
    }
    for warning in &outcome.warnings {
        logs.append(
            LogStream::System,
            format!("Safety note: {}", warning.message),
        );
    }
}

fn restore_and_log(system_guard: &SystemGuard, logs: &EngineLogStore) -> Vec<SafetyWarning> {
    let report = system_guard.restore_all();
    for action in &report.restored_actions {
        logs.append(LogStream::System, &action.summary);
    }
    for rec in &report.dry_run_records {
        logs.append(LogStream::System, &rec.description);
    }
    for warning in &report.warnings {
        logs.append(
            LogStream::System,
            format!("Safety note: {}", warning.message),
        );
    }
    report.warnings
}

fn recent_logs_indicate_mlock_failure(logs: &EngineLogStore, run_start_seq: u64) -> bool {
    let snap = logs.read_since(Some(run_start_seq), 200);
    snap.lines
        .iter()
        .filter(|entry| entry.stream != LogStream::System)
        .any(|entry| {
            let lower = entry.line.to_ascii_lowercase();
            (lower.contains("mlock")
                || lower.contains("virtuallock")
                || lower.contains("working set"))
                && (lower.contains("fail")
                    || lower.contains("error")
                    || lower.contains("unable")
                    || lower.contains("cannot")
                    || lower.contains("insufficient")
                    || lower.contains("limit"))
        })
}

fn format_endpoint(host: &str, port: u16) -> String {
    let trimmed = host.trim();
    if trimmed == "::1" {
        format!("http://[::1]:{port}")
    } else {
        format!("http://{trimmed}:{port}")
    }
}

const MAX_HEALTH_BODY_BYTES: usize = 64 * 1024;
const MAX_SLOTS_BODY_BYTES: usize = 512 * 1024;

/// Polls `llama-server`'s `/health` endpoint on loopback.
pub fn check_llama_health(host: &str, port: u16, timeout: Duration) -> HealthCheckResult {
    let Ok(client) = crate::loopback_http::build_loopback_http_client(Some(timeout)) else {
        return HealthCheckResult::Unhealthy {
            reason: "failed to build loopback HTTP client".to_owned(),
        };
    };
    check_llama_health_with_client(&client, host, port, timeout, None)
}

fn check_llama_health_with_client(
    client: &Client,
    host: &str,
    port: u16,
    timeout: Duration,
    api_key: Option<&str>,
) -> HealthCheckResult {
    let url = format!("{}/health", format_endpoint(host, port));
    let mut req = client.get(&url).timeout(timeout);
    if let Some(key) = api_key {
        req = req.bearer_auth(key);
    }
    match req.send() {
        Ok(resp) => {
            let code = resp.status();
            if code.is_success() {
                HealthCheckResult::Ready
            } else if code.as_u16() == 503 {
                let body =
                    crate::loopback_http::read_bounded_http_body(resp, MAX_HEALTH_BODY_BYTES)
                        .unwrap_or_default();
                let msg =
                    parse_health_message(&body).unwrap_or_else(|| "model is loading".to_owned());
                HealthCheckResult::Loading { message: msg }
            } else {
                HealthCheckResult::Unhealthy {
                    reason: format!("health endpoint returned HTTP {code}"),
                }
            }
        }
        Err(err) => HealthCheckResult::Unhealthy {
            reason: format!("health check failed: {err}"),
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SlotsPollResult {
    Busy,
    Idle,
    Unavailable(u16),
    TransientError,
}

fn poll_llama_slots(host: &str, port: u16) -> SlotsPollResult {
    let Ok(client) =
        crate::loopback_http::build_loopback_http_client(Some(Duration::from_millis(300)))
    else {
        return SlotsPollResult::TransientError;
    };
    poll_llama_slots_with_client(&client, host, port, None)
}

fn poll_llama_slots_with_client(
    client: &Client,
    host: &str,
    port: u16,
    api_key: Option<&str>,
) -> SlotsPollResult {
    let url = format!("{}/slots", format_endpoint(host, port));
    let mut req = client.get(&url).timeout(Duration::from_millis(300));
    if let Some(key) = api_key {
        req = req.bearer_auth(key);
    }
    let Ok(resp) = req.send() else {
        return SlotsPollResult::TransientError;
    };
    let status = resp.status();
    if matches!(status.as_u16(), 401 | 404 | 501) {
        return SlotsPollResult::Unavailable(status.as_u16());
    }
    if !status.is_success() {
        return SlotsPollResult::TransientError;
    }
    let Ok(body) = crate::loopback_http::read_bounded_http_body(resp, MAX_SLOTS_BODY_BYTES) else {
        return SlotsPollResult::TransientError;
    };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&body) else {
        return SlotsPollResult::TransientError;
    };
    let Some(slots) = json.as_array() else {
        return SlotsPollResult::TransientError;
    };
    let busy = slots.iter().any(|slot| {
        slot.get("is_processing")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    });
    if busy {
        SlotsPollResult::Busy
    } else {
        SlotsPollResult::Idle
    }
}

/// Best-effort query to `llama-server`'s `/slots` endpoint to detect active generation.
pub fn check_llama_slots_busy(host: &str, port: u16) -> Option<bool> {
    match poll_llama_slots(host, port) {
        SlotsPollResult::Busy => Some(true),
        SlotsPollResult::Idle => Some(false),
        SlotsPollResult::Unavailable(_) | SlotsPollResult::TransientError => None,
    }
}

fn is_poll_due(last: Option<Instant>, interval: Duration) -> bool {
    last.is_none_or(|t| t.elapsed() >= interval)
}

fn parse_health_message(body: &str) -> Option<String> {
    let val: serde_json::Value = serde_json::from_str(body).ok()?;
    val.get("error")
        .and_then(|e| e.get("message"))
        .and_then(serde_json::Value::as_str)
        .or_else(|| val.get("status").and_then(serde_json::Value::as_str))
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poll_due_handles_none_immediately_without_instant_underflow() {
        assert!(is_poll_due(None, Duration::from_secs(3600)));
        assert!(!is_poll_due(Some(Instant::now()), Duration::from_secs(60)));
        assert!(is_poll_due(Some(Instant::now()), Duration::ZERO));
    }

    #[test]
    fn loopback_health_and_slots_refuse_redirects_and_bound_response_bodies() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        fn spawn_one_shot(response_head: String, body: Vec<u8>) -> u16 {
            let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback");
            let port = listener.local_addr().expect("local addr").port();
            std::thread::spawn(move || {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut buf = [0_u8; 1024];
                    let _ = stream.read(&mut buf);
                    let _ = stream.write_all(response_head.as_bytes());
                    let _ = stream.write_all(&body);
                    let _ = stream.flush();
                }
            });
            port
        }

        // Redirect must NOT be followed (treated as Unhealthy / non-2xx).
        let target_listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind target");
        let target_port = target_listener.local_addr().expect("target addr").port();
        let redirect_port = spawn_one_shot(
            format!(
                "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{target_port}/ok\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            ),
            Vec::new(),
        );
        let res = check_llama_health("127.0.0.1", redirect_port, Duration::from_secs(2));
        assert!(matches!(
            res,
            HealthCheckResult::Unhealthy { ref reason } if reason.contains("302")
        ));

        // Oversized 503 health body must fall back cleanly without buffering unbounded memory.
        let huge_health_body = vec![b'x'; MAX_HEALTH_BODY_BYTES + 128];
        let health_port = spawn_one_shot(
            format!(
                "HTTP/1.1 503 Service Unavailable\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                huge_health_body.len()
            ),
            huge_health_body,
        );
        let res_503 = check_llama_health("127.0.0.1", health_port, Duration::from_secs(2));
        assert!(matches!(
            res_503,
            HealthCheckResult::Loading { ref message } if message == "model is loading"
        ));

        // Oversized /slots body must be rejected as TransientError.
        let huge_slots_body = vec![b' '; MAX_SLOTS_BODY_BYTES + 128];
        let slots_port = spawn_one_shot(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                huge_slots_body.len()
            ),
            huge_slots_body,
        );
        assert_eq!(
            poll_llama_slots("127.0.0.1", slots_port),
            SlotsPollResult::TransientError
        );
    }
}
