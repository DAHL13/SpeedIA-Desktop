use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use speedia_core::catalog::ParamCatalog;
use speedia_core::engine_config::{SupportedFlags, format_command_line};
use speedia_core::restore::SafetyWarning;
use speedia_platform::{SystemGuard, SystemTuningOutcome};

use crate::EngineError;
use crate::discovery::ApprovedEngineBinary;
use crate::job_object::{ProcessJobGuard, terminate_child_and_guard};
use crate::logs::{EngineLogStore, LogStream, PipeReaderHandles, spawn_pipe_readers};
use crate::ollama::format_ollama_command_preview;
use crate::probe::configure_background_command;
use crate::telemetry::is_engine_status_active;
use crate::traits::{EngineKind, EngineStatus};

use super::session_bridge::sync_session_bridge_from_state;
use super::types::{EngineRuntimeSnapshot, ManagerState, StatusListener};

pub(super) struct ClearInstanceLockOnExit {
    pub(super) paths: crate::paths::SpeediaPaths,
    pub(super) session_bridge_io_lock: Arc<Mutex<()>>,
    pub(super) state: Arc<Mutex<ManagerState>>,
    pub(super) logs: EngineLogStore,
}

impl Drop for ClearInstanceLockOnExit {
    fn drop(&mut self) {
        let should_sync_remove = if let Ok(mut guard) = self.state.lock() {
            guard.instance_lock = None;
            guard.child.is_none() || !is_engine_status_active(&guard.status)
        } else {
            false
        };
        if should_sync_remove {
            sync_session_bridge_from_state(
                &self.paths,
                &self.session_bridge_io_lock,
                &self.state,
                &self.logs,
            );
        }
    }
}

pub(super) fn emit_status_snapshot(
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

pub(super) fn ensure_loopback_port_available(host: &str, port: u16) -> Result<(), EngineError> {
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

pub(super) fn spawn_server_process(
    binary: &ApprovedEngineBinary,
    args: &[String],
    logs: &EngineLogStore,
) -> Result<(Child, ProcessJobGuard, PipeReaderHandles), EngineError> {
    spawn_process_with_env(binary.as_path(), args, &[], false, logs)
}

pub(super) fn spawn_process_with_env(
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

pub(super) fn take_process_for_termination(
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

pub(super) fn finish_process_termination(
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

pub(super) fn build_snapshot_from_state(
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
        router_bridge_active: guard.router_bridge_active,
    }
}

pub(super) fn supported_flags_support_catalog_metrics(supported: &SupportedFlags) -> bool {
    let Some(spec) = ParamCatalog::default_catalog().get("metrics") else {
        return false;
    };
    supported.supports(&spec.flag) || spec.aliases.iter().any(|alias| supported.supports(alias))
}

pub(super) fn log_tuning_outcome(logs: &EngineLogStore, outcome: &SystemTuningOutcome) {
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

pub(super) fn restore_and_log(
    system_guard: &SystemGuard,
    logs: &EngineLogStore,
) -> Vec<SafetyWarning> {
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

pub(super) fn recent_logs_indicate_mlock_failure(
    logs: &EngineLogStore,
    run_start_seq: u64,
) -> bool {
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

pub(super) fn format_endpoint(host: &str, port: u16) -> String {
    let trimmed = host.trim();
    if trimmed == "::1" {
        format!("http://[::1]:{port}")
    } else {
        format!("http://{trimmed}:{port}")
    }
}
