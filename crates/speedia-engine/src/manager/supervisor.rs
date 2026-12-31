use std::process::Child;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use reqwest::blocking::Client;
use speedia_core::engine_config::build_command;
use speedia_core::restore::{SafetyWarning, SafetyWarningCode, SystemTuningOptions};
use speedia_platform::SystemGuard;

use crate::EngineError;
use crate::discovery::ApprovedEngineBinary;
use crate::job_object::{poll_child_exit_and_cleanup, terminate_child_and_guard};
use crate::logs::{EngineLogStore, LogStream};
use crate::ollama::{check_ollama_health_with_client, preload_ollama_model, resolve_ollama_binary};
use crate::paths::SpeediaPaths;
use crate::traits::{EngineKind, EngineStatus};

use super::api_key::{append_api_key_args, materialize_redacted_api_key_args};
use super::health::{
    SlotsPollResult, check_llama_health, check_llama_health_with_client, is_poll_due,
    poll_llama_slots, poll_llama_slots_with_client,
};
use super::process::{
    ClearInstanceLockOnExit, build_snapshot_from_state, emit_status_snapshot,
    ensure_loopback_port_available, finish_process_termination, format_endpoint,
    recent_logs_indicate_mlock_failure, restore_and_log, spawn_process_with_env,
    spawn_server_process, take_process_for_termination,
};
use super::session_bridge::{next_session_timestamp_ms, sync_session_bridge_from_state};
use super::types::{
    AutoRestartConfig, EngineNoteCode, HealthCheckResult, ManagerState, StatusListener, clear_note,
    set_note,
};

struct SupervisorCtx {
    paths: SpeediaPaths,
    state: Arc<Mutex<ManagerState>>,
    wake: Arc<Condvar>,
    logs: EngineLogStore,
    system_guard: Arc<SystemGuard>,
    status_listener: Arc<Mutex<Option<StatusListener>>>,
    session_bridge_io_lock: Arc<Mutex<()>>,
    http_client: Option<Client>,
    last_health_check: Option<Instant>,
    last_slots_check: Option<Instant>,
    phase_started: Instant,
    consecutive_slots_unavailable: u32,
    idle_unload_suspended: bool,
}

struct TickSnapshot {
    active_kind: EngineKind,
    status: EngineStatus,
    host: String,
    port: u16,
    startup_timeout_secs: u64,
    idle_timeout_secs: Option<u64>,
    auto_restart: AutoRestartConfig,
    system_tuning: SystemTuningOptions,
    child_exit: Option<std::process::ExitStatus>,
    pid: Option<u32>,
    engine_proc_name: &'static str,
}

impl SupervisorCtx {
    fn handle_child_exit(
        &mut self,
        tick: &TickSnapshot,
        exit_status: std::process::ExitStatus,
    ) -> bool {
        let paths = &self.paths;
        let state = &self.state;
        let wake = &self.wake;
        let logs = &self.logs;
        let system_guard = &self.system_guard;
        let status_listener = &self.status_listener;
        let session_bridge_io_lock = &self.session_bridge_io_lock;
        let active_kind = tick.active_kind;
        let host = &tick.host;
        let port = tick.port;
        let idle_timeout_secs = tick.idle_timeout_secs;
        let auto_restart = &tick.auto_restart;
        let system_tuning = &tick.system_tuning;
        let pid = tick.pid;
        let engine_proc_name = tick.engine_proc_name;
        let mut phase_started = self.phase_started;
        let mut last_health_check = self.last_health_check;
        let mut last_slots_check = self.last_slots_check;
        let mut consecutive_slots_unavailable = self.consecutive_slots_unavailable;
        let mut idle_unload_suspended = self.idle_unload_suspended;

        let exit_flow = (|| -> bool {
            let reason = format!("{engine_proc_name} exited unexpectedly ({exit_status})");
            logs.append(LogStream::System, &reason);

            let (mlock_candidate, mut pipe_readers, run_start_seq) = {
                let Ok(mut guard) = state.lock() else {
                    return false;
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
                    return false;
                }
                if recent_logs_indicate_mlock_failure(logs, run_start_seq) {
                    fallback_cfg.mlock = false;
                    let bin_str = bin.to_string_lossy().into_owned();
                    if let Ok(approved_bin) = ApprovedEngineBinary::verify(paths, &bin)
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
                                spawn_server_process(&approved_bin, args, logs)
                        {
                            let new_pid = new_child.id();
                            let Ok(guard) = state.lock() else {
                                terminate_child_and_guard(&mut new_child, Some(&mut new_job));
                                new_readers.join_with_timeout(Duration::from_millis(200));
                                return false;
                            };
                            if guard.stop_requested {
                                terminate_child_and_guard(&mut new_child, Some(&mut new_job));
                                new_readers.join_with_timeout(Duration::from_millis(200));
                                return false;
                            }
                            drop(guard);

                            let mut prio_warnings =
                                system_guard.update_engine_process(pid, new_pid, system_tuning);
                            let mlock_warning = SafetyWarning {
                                code: SafetyWarningCode::MlockFallback,
                                message: "mlock failed (insufficient permissions or working set limit); continuing without mlock.".to_owned(),
                            };
                            system_guard.record_runtime_warning(mlock_warning.clone());
                            logs.append(
                                LogStream::System,
                                format!("{} (respawned PID {new_pid})", mlock_warning.message),
                            );

                            let updated_ok = {
                                let Ok(mut guard) = state.lock() else {
                                    terminate_child_and_guard(&mut new_child, Some(&mut new_job));
                                    new_readers.join_with_timeout(Duration::from_millis(200));
                                    return false;
                                };
                                if guard.stop_requested {
                                    terminate_child_and_guard(&mut new_child, Some(&mut new_job));
                                    new_readers.join_with_timeout(Duration::from_millis(200));
                                    return false;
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
                                guard.session_started_at_unix_ms = Some(next_session_timestamp_ms(
                                    guard.session_started_at_unix_ms,
                                ));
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
                                true
                            };
                            if updated_ok {
                                sync_session_bridge_from_state(
                                    paths,
                                    session_bridge_io_lock,
                                    state,
                                    logs,
                                );
                                if let Ok(guard) = state.lock() {
                                    let snap =
                                        build_snapshot_from_state(&guard, logs.log_file_path());
                                    drop(guard);
                                    emit_status_snapshot(status_listener, &snap);
                                }
                                return true;
                            }
                            return false;
                        }
                    }
                }
            }

            let should_restart = {
                let Ok(mut guard) = state.lock() else {
                    return false;
                };
                guard.child = None;
                guard.job_guard = None;
                guard.router_bridge_active = false;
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
                    true
                } else {
                    false
                }
            };
            sync_session_bridge_from_state(paths, session_bridge_io_lock, state, logs);
            if should_restart {
                let restart_snap = state
                    .lock()
                    .ok()
                    .map(|guard| build_snapshot_from_state(&guard, logs.log_file_path()));
                if let Some(snap) = restart_snap {
                    emit_status_snapshot(status_listener, &snap);
                }
            }

            if !should_restart {
                let restore_warnings = restore_and_log(system_guard, logs);
                let failed_snap = state.lock().ok().and_then(|mut guard| {
                    if guard.stop_requested {
                        return None;
                    }
                    guard.status = EngineStatus::Failed { reason };
                    guard.active_api_key = None;
                    guard.session_started_at_unix_ms = None;
                    guard.router_bridge_active = false;
                    guard.safety_warnings.extend(restore_warnings);
                    Some(build_snapshot_from_state(&guard, logs.log_file_path()))
                });
                if let Some(snap) = failed_snap {
                    emit_status_snapshot(status_listener, &snap);
                }
                return false;
            }

            // Backoff sleep, interruptible by stop().
            let backoff = Duration::from_millis(auto_restart.backoff_ms.max(50));
            {
                let Ok(guard) = state.lock() else {
                    return false;
                };
                let (guard, _) = wake
                    .wait_timeout(guard, backoff)
                    .unwrap_or_else(|e| e.into_inner());
                if guard.stop_requested {
                    return false;
                }
            }

            let respawn_inputs = {
                let Ok(guard) = state.lock() else {
                    return false;
                };
                if guard.stop_requested {
                    return false;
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
            let respawn_result = ensure_loopback_port_available(host, port).and_then(|()| {
                respawn_inputs.and_then(|(kind, bin, args, env_vars)| match kind {
                    EngineKind::LlamaCpp => ApprovedEngineBinary::verify(paths, &bin)
                        .and_then(|approved| spawn_server_process(&approved, &args, logs)),
                    EngineKind::Ollama => resolve_ollama_binary(&bin)
                        .ok_or_else(|| EngineError::NotFound {
                            engine: bin.display().to_string(),
                        })
                        .and_then(|resolved| {
                            spawn_process_with_env(&resolved, &args, &env_vars, true, logs)
                        }),
                })
            });

            match respawn_result {
                Ok((mut new_child, mut new_job, mut new_readers)) => {
                    let new_pid = new_child.id();
                    if state.lock().map(|g| g.stop_requested).unwrap_or(true) {
                        terminate_child_and_guard(&mut new_child, Some(&mut new_job));
                        new_readers.join_with_timeout(Duration::from_millis(200));
                        return false;
                    }
                    logs.append(
                        LogStream::System,
                        format!("Respawned {engine_proc_name} (PID {new_pid})"),
                    );
                    let mut prio_warnings =
                        system_guard.update_engine_process(pid, new_pid, system_tuning);
                    let respawn_updated = {
                        let Ok(mut guard) = state.lock() else {
                            terminate_child_and_guard(&mut new_child, Some(&mut new_job));
                            new_readers.join_with_timeout(Duration::from_millis(200));
                            return false;
                        };
                        if guard.stop_requested {
                            terminate_child_and_guard(&mut new_child, Some(&mut new_job));
                            new_readers.join_with_timeout(Duration::from_millis(200));
                            return false;
                        }
                        guard.child = Some(new_child);
                        guard.job_guard = Some(new_job);
                        guard.pipe_readers = Some(new_readers);
                        guard.run_start_seq = respawn_start_seq;
                        guard.last_activity = Instant::now();
                        guard.session_started_at_unix_ms =
                            Some(next_session_timestamp_ms(guard.session_started_at_unix_ms));
                        guard.safety_warnings.append(&mut prio_warnings);
                        phase_started = Instant::now();
                        last_health_check = None;
                        last_slots_check = None;
                        true
                    };
                    if respawn_updated {
                        sync_session_bridge_from_state(paths, session_bridge_io_lock, state, logs);
                        if let Ok(guard) = state.lock() {
                            let respawn_snap =
                                build_snapshot_from_state(&guard, logs.log_file_path());
                            drop(guard);
                            emit_status_snapshot(status_listener, &respawn_snap);
                        }
                    }
                }
                Err(err) => {
                    let restore_warnings = restore_and_log(system_guard, logs);
                    let failed_snap = state.lock().ok().and_then(|mut guard| {
                        if guard.stop_requested {
                            return None;
                        }
                        guard.status = EngineStatus::Failed {
                            reason: format!("auto-restart failed: {err}"),
                        };
                        guard.active_api_key = None;
                        guard.session_started_at_unix_ms = None;
                        guard.router_bridge_active = false;
                        guard.safety_warnings.extend(restore_warnings);
                        Some(build_snapshot_from_state(&guard, logs.log_file_path()))
                    });
                    sync_session_bridge_from_state(paths, session_bridge_io_lock, state, logs);
                    if let Some(snap) = failed_snap {
                        emit_status_snapshot(status_listener, &snap);
                    }
                    return false;
                }
            }
            true
        })();
        self.phase_started = phase_started;
        self.last_health_check = last_health_check;
        self.last_slots_check = last_slots_check;
        self.consecutive_slots_unavailable = consecutive_slots_unavailable;
        self.idle_unload_suspended = idle_unload_suspended;
        exit_flow
    }

    fn poll_starting(&mut self, tick: &TickSnapshot) -> bool {
        let state = &self.state;
        let logs = &self.logs;
        let system_guard = &self.system_guard;
        let status_listener = &self.status_listener;
        let http_client = &self.http_client;
        let active_kind = tick.active_kind;
        let host = &tick.host;
        let port = tick.port;
        let startup_timeout_secs = tick.startup_timeout_secs;
        let pid = tick.pid;
        let engine_proc_name = tick.engine_proc_name;
        let phase_started = self.phase_started;
        let last_health_check = &mut self.last_health_check;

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
            let restore_warnings = restore_and_log(system_guard, logs);
            let failed_snap = state.lock().ok().and_then(|mut guard| {
                if guard.stop_requested {
                    return None;
                }
                guard.status = EngineStatus::Failed { reason };
                guard.active_api_key = None;
                guard.session_started_at_unix_ms = None;
                guard.router_bridge_active = false;
                guard.safety_warnings.extend(restore_warnings);
                Some(build_snapshot_from_state(&guard, logs.log_file_path()))
            });
            sync_session_bridge_from_state(&self.paths, &self.session_bridge_io_lock, state, logs);
            if let Some(snap) = failed_snap {
                emit_status_snapshot(status_listener, &snap);
            }
            return false;
        }

        if is_poll_due(*last_health_check, Duration::from_millis(150)) {
            *last_health_check = Some(Instant::now());
            let api_key_opt = state.lock().ok().and_then(|g| {
                g.active_api_key
                    .as_ref()
                    .map(|k| k.expose_secret().to_owned())
            });
            let health = match (active_kind, http_client.as_ref()) {
                (EngineKind::LlamaCpp, Some(client)) => check_llama_health_with_client(
                    client,
                    host,
                    port,
                    Duration::from_millis(500),
                    api_key_opt.as_deref(),
                ),
                (EngineKind::LlamaCpp, None) => {
                    check_llama_health(host, port, Duration::from_millis(500))
                }
                (EngineKind::Ollama, Some(client)) => {
                    check_ollama_health_with_client(client, host, port, Duration::from_millis(500))
                }
                (EngineKind::Ollama, None) => {
                    crate::ollama::check_ollama_health(host, port, Duration::from_millis(500))
                }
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
                        return true;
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
                            host,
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
                    let endpoint = format_endpoint(host, port);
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
                        format!("Engine healthy at {}", format_endpoint(host, port)),
                    );
                    emit_status_snapshot(status_listener, &snap);
                }
            }
        }
        true
    }

    fn poll_running(&mut self, tick: &TickSnapshot) -> bool {
        let state = &self.state;
        let logs = &self.logs;
        let system_guard = &self.system_guard;
        let status_listener = &self.status_listener;
        let http_client = &self.http_client;
        let active_kind = tick.active_kind;
        let host = &tick.host;
        let port = tick.port;
        let idle_timeout_secs = tick.idle_timeout_secs;
        let pid = tick.pid;
        let last_health_check = &mut self.last_health_check;
        let last_slots_check = &mut self.last_slots_check;
        let consecutive_slots_unavailable = &mut self.consecutive_slots_unavailable;
        let idle_unload_suspended = &mut self.idle_unload_suspended;

        if active_kind == EngineKind::LlamaCpp
            && let Some(idle_secs) = idle_timeout_secs
            && !*idle_unload_suspended
        {
            if is_poll_due(*last_slots_check, Duration::from_millis(500)) {
                *last_slots_check = Some(Instant::now());
                let api_key_opt = state.lock().ok().and_then(|g| {
                    g.active_api_key
                        .as_ref()
                        .map(|k| k.expose_secret().to_owned())
                });
                let slots_poll = match http_client.as_ref() {
                    Some(client) => {
                        poll_llama_slots_with_client(client, host, port, api_key_opt.as_deref())
                    }
                    None => poll_llama_slots(host, port),
                };
                match slots_poll {
                    SlotsPollResult::Busy => {
                        *consecutive_slots_unavailable = 0;
                        if let Ok(mut guard) = state.lock() {
                            guard.last_activity = Instant::now();
                        }
                    }
                    SlotsPollResult::Idle => {
                        *consecutive_slots_unavailable = 0;
                    }
                    SlotsPollResult::Unavailable(code) => {
                        *consecutive_slots_unavailable =
                            consecutive_slots_unavailable.saturating_add(1);
                        if *consecutive_slots_unavailable >= 2 {
                            *idle_unload_suspended = true;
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
                                Some(build_snapshot_from_state(&guard, logs.log_file_path()))
                            });
                            if let Some(snap) = suspended_snap {
                                emit_status_snapshot(status_listener, &snap);
                            }
                        }
                    }
                    SlotsPollResult::TransientError => {}
                }
            }

            if !*idle_unload_suspended {
                let idle_expired = {
                    let Ok(guard) = state.lock() else {
                        return false;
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
                    let restore_warnings = restore_and_log(system_guard, logs);
                    let stopped_snap = state.lock().ok().and_then(|mut guard| {
                        if guard.stop_requested {
                            return None;
                        }
                        guard.status = EngineStatus::Stopped;
                        guard.active_api_key = None;
                        guard.session_started_at_unix_ms = None;
                        guard.router_bridge_active = false;
                        set_note(
                            &mut guard,
                            EngineNoteCode::UnloadedDueToInactivity,
                            "Unloaded due to inactivity",
                        );
                        guard.safety_warnings.extend(restore_warnings);
                        Some(build_snapshot_from_state(&guard, logs.log_file_path()))
                    });
                    sync_session_bridge_from_state(
                        &self.paths,
                        &self.session_bridge_io_lock,
                        state,
                        logs,
                    );
                    if let Some(snap) = stopped_snap {
                        emit_status_snapshot(status_listener, &snap);
                    }
                    return false;
                }
            }
        }

        if is_poll_due(*last_health_check, Duration::from_secs(2)) {
            *last_health_check = Some(Instant::now());
            let api_key_opt = state.lock().ok().and_then(|g| {
                g.active_api_key
                    .as_ref()
                    .map(|k| k.expose_secret().to_owned())
            });
            let health = match (active_kind, http_client.as_ref()) {
                (EngineKind::LlamaCpp, Some(client)) => check_llama_health_with_client(
                    client,
                    host,
                    port,
                    Duration::from_millis(800),
                    api_key_opt.as_deref(),
                ),
                (EngineKind::LlamaCpp, None) => {
                    check_llama_health(host, port, Duration::from_millis(800))
                }
                (EngineKind::Ollama, Some(client)) => {
                    check_ollama_health_with_client(client, host, port, Duration::from_millis(800))
                }
                (EngineKind::Ollama, None) => {
                    crate::ollama::check_ollama_health(host, port, Duration::from_millis(800))
                }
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
                                endpoint: format_endpoint(host, port),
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
                emit_status_snapshot(status_listener, &snap);
            }
        }
        true
    }
}

pub(super) fn supervisor_loop(
    paths: SpeediaPaths,
    state: Arc<Mutex<ManagerState>>,
    wake: Arc<Condvar>,
    logs: EngineLogStore,
    system_guard: Arc<SystemGuard>,
    status_listener: Arc<Mutex<Option<StatusListener>>>,
    session_bridge_io_lock: Arc<Mutex<()>>,
) {
    crate::download::ensure_rustls_provider();
    let _release_instance_lock = ClearInstanceLockOnExit {
        paths: paths.clone(),
        session_bridge_io_lock: Arc::clone(&session_bridge_io_lock),
        state: Arc::clone(&state),
        logs: logs.clone(),
    };
    let http_client = crate::loopback_http::build_loopback_http_client(None).ok();

    let mut ctx = SupervisorCtx {
        paths,
        state,
        wake,
        logs,
        system_guard,
        status_listener,
        session_bridge_io_lock,
        http_client,
        last_health_check: None,
        last_slots_check: None,
        phase_started: Instant::now(),
        consecutive_slots_unavailable: 0,
        idle_unload_suspended: false,
    };

    loop {
        let tick = {
            let Ok(mut guard) = ctx.state.lock() else {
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
            let engine_proc_name = match guard.active_kind {
                EngineKind::LlamaCpp => "llama-server",
                EngineKind::Ollama => "ollama serve",
            };
            TickSnapshot {
                active_kind: guard.active_kind,
                status: guard.status.clone(),
                host,
                port,
                startup_timeout_secs: opts.startup_timeout_secs,
                idle_timeout_secs: opts.idle_timeout_secs,
                auto_restart: opts.auto_restart,
                system_tuning: opts.system_tuning,
                child_exit,
                pid,
                engine_proc_name,
            }
        };

        if let Some(exit_status) = tick.child_exit {
            if !ctx.handle_child_exit(&tick, exit_status) {
                return;
            }
            continue;
        }

        let keep_running = match tick.status {
            EngineStatus::Starting => ctx.poll_starting(&tick),
            EngineStatus::Running { .. } | EngineStatus::Unhealthy { .. } => {
                ctx.poll_running(&tick)
            }
            EngineStatus::Stopped | EngineStatus::Failed { .. } => return,
        };
        if !keep_running {
            return;
        }

        if let Ok(guard) = ctx.state.lock() {
            let _ = ctx.wake.wait_timeout(guard, Duration::from_millis(200));
        }
    }
}
