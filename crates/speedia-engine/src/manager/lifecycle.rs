use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use speedia_core::engine_config::{EngineConfig, build_command, format_command_line};
use speedia_platform::{InstanceLock, SystemGuard, current_platform};

use crate::EngineError;
use crate::discovery::ApprovedEngineBinary;
use crate::job_object::poll_child_exit_and_cleanup;
use crate::logs::{EngineLogStore, LogEntry, LogSnapshot, LogStream};
use crate::ollama::{build_ollama_env, resolve_ollama_binary, unload_ollama_model};
use crate::paths::SpeediaPaths;
use crate::probe::{EngineProbeResult, probe_llama_server_approved};
use crate::traits::{EngineKind, EngineStatus};

use super::api_key::{EngineApiKey, append_api_key_args};
use super::process::{
    build_snapshot_from_state, ensure_loopback_port_available, finish_process_termination,
    log_tuning_outcome, restore_and_log, spawn_process_with_env, spawn_server_process,
    supported_flags_support_catalog_metrics, take_process_for_termination,
};
use super::session_bridge::{
    next_session_timestamp_ms, remove_engine_session_file, sync_session_bridge_from_state,
};
use super::supervisor::supervisor_loop;
use super::types::{
    CachedProbe, EngineRuntimeSnapshot, LifecycleOptions, ManagerState, StatusListener, clear_note,
};

/// Thread-safe manager enforcing single-active-model lifecycle, Windows Job Object containment,
/// health checks, optional auto-restart, idle unloading, rotating logs, and Section 6.4 restoration.
pub struct EngineManager {
    pub(super) paths: SpeediaPaths,
    pub(super) logs: EngineLogStore,
    pub(super) system_guard: Arc<SystemGuard>,
    pub(super) state: Arc<Mutex<ManagerState>>,
    pub(super) wake: Arc<Condvar>,
    pub(super) lifecycle_lock: Mutex<()>,
    pub(super) supervisor: Mutex<Option<JoinHandle<()>>>,
    pub(super) probe_cache: Mutex<Option<CachedProbe>>,
    pub(super) status_listener: Arc<Mutex<Option<StatusListener>>>,
    pub(super) session_lock: Mutex<Option<InstanceLock>>,
    pub(super) session_bridge_io_lock: Arc<Mutex<()>>,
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
                session_started_at_unix_ms: None,
                router_bridge_active: false,
            })),
            wake: Arc::new(Condvar::new()),
            lifecycle_lock: Mutex::new(()),
            supervisor: Mutex::new(None),
            probe_cache: Mutex::new(None),
            status_listener: Arc::new(Mutex::new(None)),
            session_lock: Mutex::new(None),
            session_bridge_io_lock: Arc::new(Mutex::new(())),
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
            guard.session_started_at_unix_ms =
                Some(next_session_timestamp_ms(guard.session_started_at_unix_ms));
            guard.router_bridge_active = false;
        }

        sync_session_bridge_from_state(
            &self.paths,
            &self.session_bridge_io_lock,
            &self.state,
            &self.logs,
        );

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
            guard.session_started_at_unix_ms =
                Some(next_session_timestamp_ms(guard.session_started_at_unix_ms));
            guard.router_bridge_active = false;
        }

        sync_session_bridge_from_state(
            &self.paths,
            &self.session_bridge_io_lock,
            &self.state,
            &self.logs,
        );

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
            guard.router_bridge_active = false;
            guard.session_started_at_unix_ms = None;
            clear_note(&mut guard);
            guard.safety_warnings = restore_warnings;
        }

        sync_session_bridge_from_state(
            &self.paths,
            &self.session_bridge_io_lock,
            &self.state,
            &self.logs,
        );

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

    /// Enables or disables the opt-in local SpeedIA Router session bridge immediately
    /// without restarting the active engine process.
    pub fn set_router_bridge_enabled(&self, enabled: bool) -> EngineRuntimeSnapshot {
        let _lifecycle = self
            .lifecycle_lock
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if let Ok(mut guard) = self.state.lock()
            && let Some(ref mut opts) = guard.active_options
        {
            opts.allow_local_router_bridge = enabled;
        }
        sync_session_bridge_from_state(
            &self.paths,
            &self.session_bridge_io_lock,
            &self.state,
            &self.logs,
        );
        let snap = self.snapshot();
        self.emit_status(&snap);
        snap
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
                router_bridge_active: false,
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
        let session_bridge_io_lock = Arc::clone(&self.session_bridge_io_lock);

        let handle = std::thread::spawn(move || {
            supervisor_loop(
                paths,
                state,
                wake,
                logs,
                system_guard,
                status_listener,
                session_bridge_io_lock,
            );
        });

        if let Ok(mut sup_guard) = self.supervisor.lock() {
            *sup_guard = Some(handle);
        }
    }
}

impl Drop for EngineManager {
    fn drop(&mut self) {
        let _ = self.stop();
        let _ = remove_engine_session_file(&self.paths);
    }
}
