use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use speedia_core::gguf::{ModelInfo, read_model_info};
use speedia_core::hardware::HardwareFingerprint;
use speedia_core::profile::builtin_id_for_goal;
use speedia_core::tuner::{
    BenchCacheKey, DEFAULT_TIME_BUDGET_SECS, MAX_TIME_BUDGET_SECS, MIN_TIME_BUDGET_SECS,
    TunerCheckpoint, TunerOptions, TunerOutcome, TunerProgressEvent, TunerReport,
};
use speedia_core::{CoreError, OptimizationGoal, format_newer_schema_notice};
use speedia_engine::{
    BenchCacheIdentity, BenchCacheQuery, EngineSettings, EngineStatus,
    find_cached_tuner_report_for_paths, resolve_active_server_binary,
    resolve_approved_bench_binary, run_autotune_with_engine_and_io_lock,
};
use tauri::Emitter;

use crate::commands::hardware::collect_hardware_for_platform;
use crate::dto::ProfileChangedEvent;
use crate::state::{AppEngineState, lock_unpoisoned};
use crate::tray_actions::sync_tray_from_state;
use crate::tuner_controller::{
    TunerRunGuard, TunerRuntimeSnapshot, TunerStartOptions, TunerStateKind,
    checkpoint_matches_runtime_env, summarize_tuner_checkpoint,
};
use crate::validation::{
    resolve_tuner_budget_secs, validate_ipc_local_path, validate_optional_model_path,
};

pub(crate) fn find_cached_tuner_report(
    state: &AppEngineState,
    hardware: &HardwareFingerprint,
    model: &ModelInfo,
    identity: &BenchCacheIdentity,
) -> Option<TunerReport> {
    let query = BenchCacheQuery::for_environment(
        &state.paths,
        hardware,
        model,
        identity,
        Some(&state.bench_io_lock),
    );
    let lookup = find_cached_tuner_report_for_paths(&query);
    if let Some(msg) = lookup.cache_warning {
        tracing::warn!("{msg}");
        state.record_quarantine_notice(msg);
    }
    lookup.report
}

pub(crate) fn build_tuner_status_snapshot(
    state: &AppEngineState,
    model_path: Option<&Path>,
    binary_path: Option<&Path>,
) -> TunerRuntimeSnapshot {
    let mut snap = state.tuner.snapshot();
    if snap.state == TunerStateKind::Running {
        return snap;
    }

    let resolved_bin = resolve_active_server_binary(&state.paths, binary_path).ok();
    let probed = resolved_bin
        .as_deref()
        .and_then(|bin| state.manager.probe_cached(bin).ok());
    let cache_identity = state
        .resolve_bench_cache_identity(resolved_bin.as_deref().or(binary_path), probed.as_ref());
    let hardware = collect_hardware_for_platform(
        state.platform.as_ref(),
        &state.paths,
        resolved_bin.as_deref(),
    );

    let model_info = model_path
        .filter(|p| !p.as_os_str().is_empty())
        .and_then(|p| read_model_info(p).ok());

    let mut cached_report_available = false;
    let mut compatible_key: Option<BenchCacheKey> = None;

    if let Some(m) = model_info.as_ref() {
        let query = BenchCacheQuery::for_environment(
            &state.paths,
            &hardware,
            m,
            &cache_identity,
            Some(&state.bench_io_lock),
        );
        let key = query.cache_key();
        if let Some(cached) = find_cached_tuner_report(state, &hardware, m, &cache_identity) {
            cached_report_available = true;
            if snap.report.is_none() || snap.model_path.as_deref() != Some(m.path.as_str()) {
                snap.report = Some(cached);
                snap.model_path = Some(m.path.clone());
                snap.state = TunerStateKind::Completed;
            }
        } else if snap.model_path.as_deref() != Some(m.path.as_str()) {
            snap.report = None;
            snap.progress = None;
            snap.error = None;
            snap.state = TunerStateKind::Idle;
            snap.model_path = Some(m.path.clone());
        }
        compatible_key = Some(key);
    }
    snap.cached_report_available = cached_report_available;

    let resolved_bench_bin =
        resolve_approved_bench_binary(&state.paths, resolved_bin.as_deref().or(binary_path)).ok();
    let loaded_cp = {
        let _guard = lock_unpoisoned(&state.bench_io_lock);
        state.load_checkpoint_checked()
    };
    snap.checkpoint = loaded_cp.map(|cp| {
        let compatible = compatible_key.as_ref().is_some_and(|k| {
            checkpoint_matches_runtime_env(
                &cp,
                k,
                resolved_bench_bin
                    .as_ref()
                    .map(|approved| approved.as_path()),
            )
        });
        summarize_tuner_checkpoint(&cp, compatible)
    });

    snap
}

#[tauri::command]
pub(crate) async fn get_tuner_status(
    state: tauri::State<'_, AppEngineState>,
    model_path: Option<String>,
) -> Result<TunerRuntimeSnapshot, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let model_buf = validate_optional_model_path(model_path.as_deref())?;
        Ok(build_tuner_status_snapshot(
            &temp_state,
            model_buf.as_deref(),
            None,
        ))
    })
    .await
    .map_err(|err| format!("Failed to read tuner status: {err}"))?
}

pub(crate) fn resolve_tuner_options_for_start(
    state: &AppEngineState,
    model_path: &Path,
    goal: OptimizationGoal,
    start_opts: &TunerStartOptions,
    settings: &EngineSettings,
    time_budget_secs: u64,
) -> TunerOptions {
    let time_budget_explicit = start_opts.time_budget_explicit.unwrap_or_else(|| {
        start_opts
            .time_budget_secs
            .is_some_and(|v| v != DEFAULT_TIME_BUDGET_SECS)
    });
    let mut tuner_opts = TunerOptions {
        goal,
        time_budget_secs,
        time_budget_explicit,
        allow_kv_quality_loss: start_opts.allow_kv_quality_loss.unwrap_or(false),
        force_rerun: start_opts.force_rerun.unwrap_or(false),
        resume: start_opts.resume.unwrap_or(false),
        extended_thermal_test: start_opts.extended_thermal_test.unwrap_or(false),
        repetitions_override: None,
        n_prompt_override: None,
        n_gen_override: None,
        host: settings.host.clone(),
        port: settings.port,
        seed_config: None,
        seed_label: None,
    };

    if tuner_opts.resume {
        let loaded_cp = {
            let _guard = lock_unpoisoned(&state.bench_io_lock);
            state.load_checkpoint_checked()
        };
        if let Some(cp) = loaded_cp
            && let Ok(model) = read_model_info(model_path)
        {
            let server_bin = resolve_active_server_binary(&state.paths, None).ok();
            let probed = server_bin
                .as_deref()
                .and_then(|bin| state.manager.probe_cached(bin).ok());
            let cache_identity =
                state.resolve_bench_cache_identity(server_bin.as_deref(), probed.as_ref());
            let hardware = collect_hardware_for_platform(
                state.platform.as_ref(),
                &state.paths,
                server_bin.as_deref(),
            );
            let base_key = BenchCacheQuery::for_environment(
                &state.paths,
                &hardware,
                &model,
                &cache_identity,
                Some(&state.bench_io_lock),
            )
            .cache_key();
            let bench_bin = resolve_approved_bench_binary(&state.paths, server_bin.as_deref()).ok();
            if checkpoint_matches_runtime_env(
                &cp,
                &base_key,
                bench_bin.as_ref().map(|approved| approved.as_path()),
            ) {
                tuner_opts.goal = cp.options.goal;
                tuner_opts.time_budget_secs = cp
                    .options
                    .time_budget_secs
                    .clamp(MIN_TIME_BUDGET_SECS, MAX_TIME_BUDGET_SECS);
                tuner_opts.time_budget_explicit = cp.options.time_budget_explicit;
                tuner_opts.allow_kv_quality_loss = cp.options.allow_kv_quality_loss;
                tuner_opts.extended_thermal_test = cp.options.extended_thermal_test;
                tuner_opts.repetitions_override = cp.options.repetitions_override;
                tuner_opts.n_prompt_override = cp.options.n_prompt_override;
                tuner_opts.n_gen_override = cp.options.n_gen_override;
            }
        }
    }

    tuner_opts
}

pub(crate) fn run_autotune_from_start_options<F>(
    state: &AppEngineState,
    model_path: &Path,
    goal: OptimizationGoal,
    start_opts: &TunerStartOptions,
    time_budget_secs: u64,
    cancel_flag: Arc<AtomicBool>,
    on_progress: F,
) -> (OptimizationGoal, Result<TunerOutcome, String>)
where
    F: FnMut(TunerProgressEvent),
{
    let settings = state.load_settings_checked();
    let tuner_opts = resolve_tuner_options_for_start(
        state,
        model_path,
        goal,
        start_opts,
        &settings,
        time_budget_secs,
    );
    let effective_goal = tuner_opts.goal;
    let res = run_autotune_worker_core(state, model_path, tuner_opts, cancel_flag, on_progress);
    (effective_goal, res)
}

pub(crate) fn run_autotune_worker_core<F>(
    state: &AppEngineState,
    model_path: &Path,
    options: TunerOptions,
    cancel_flag: Arc<AtomicBool>,
    on_progress: F,
) -> Result<TunerOutcome, String>
where
    F: FnMut(TunerProgressEvent),
{
    let model = read_model_info(model_path).map_err(|e| e.to_string())?;
    let server_bin = resolve_active_server_binary(&state.paths, None).ok();
    let supported_flags = server_bin
        .as_deref()
        .and_then(|b| state.manager.probe_cached(b).ok())
        .map(|p| p.supported_flags);
    let hardware =
        collect_hardware_for_platform(state.platform.as_ref(), &state.paths, server_bin.as_deref());

    run_autotune_with_engine_and_io_lock(
        &state.paths,
        server_bin.as_deref(),
        &hardware,
        &model,
        supported_flags.as_ref(),
        options,
        cancel_flag,
        Some(&state.bench_io_lock),
        on_progress,
    )
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub(crate) async fn start_autotune(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
    model_path: String,
    goal: OptimizationGoal,
    options: Option<TunerStartOptions>,
) -> Result<TunerRuntimeSnapshot, String> {
    let temp_state = state.inner().clone();
    let trimmed_model = model_path.trim().to_owned();
    if trimmed_model.is_empty() {
        return Err("Please select a .gguf model file before running Optimize.".to_owned());
    }
    validate_ipc_local_path(Path::new(&trimmed_model), "model_path")?;
    let start_opts = options.unwrap_or_default();
    let time_budget_secs = resolve_tuner_budget_secs(start_opts.time_budget_secs)?;

    let cancel_flag = Arc::new(AtomicBool::new(false));
    {
        let _coord = lock_unpoisoned(&temp_state.engine_lifecycle_coord);
        let mut snap_guard = temp_state
            .tuner
            .snapshot
            .lock()
            .map_err(|_| "tuner state lock poisoned".to_owned())?;
        if snap_guard.state == TunerStateKind::Running {
            return Err("An optimization session is already running.".to_owned());
        }
        *snap_guard = TunerRuntimeSnapshot {
            state: TunerStateKind::Running,
            model_path: Some(trimmed_model.clone()),
            goal: Some(goal),
            progress: None,
            report: None,
            cached_report_available: false,
            checkpoint: None,
            error: None,
        };
        if let Ok(mut cf_guard) = temp_state.tuner.cancel_flag.lock() {
            *cf_guard = Some(Arc::clone(&cancel_flag));
        }
    }

    let initial_snap = temp_state.tuner.snapshot();
    let _ = app_handle.emit("tuner://progress", &initial_snap);
    temp_state
        .web_panel
        .broadcast_engine_status(&temp_state.manager.snapshot());

    let app_for_thread = app_handle.clone();
    temp_state.tuner.mark_worker_started();
    let tuner_for_store = Arc::clone(&temp_state.tuner);

    let worker_handle = std::thread::spawn(move || {
        let mut run_guard = TunerRunGuard::new(
            Arc::clone(&temp_state.tuner),
            Arc::clone(&temp_state.web_panel),
            Arc::clone(&temp_state.manager),
            Some(app_for_thread.clone()),
            Some(trimmed_model.clone()),
            Some(goal),
        );
        let mut stopped_active_engine = false;
        let stop_res = {
            let _coord = lock_unpoisoned(&temp_state.engine_lifecycle_coord);
            let current_engine_status = temp_state.manager.snapshot().status;
            if matches!(
                current_engine_status,
                EngineStatus::Starting
                    | EngineStatus::Running { .. }
                    | EngineStatus::Unhealthy { .. }
            ) {
                Some(temp_state.manager.stop())
            } else {
                None
            }
        };
        if let Some(res) = stop_res {
            if let Err(err) = res {
                if let Ok(mut cf_guard) = temp_state.tuner.cancel_flag.lock() {
                    *cf_guard = None;
                }
                let failed = TunerRuntimeSnapshot {
                    state: TunerStateKind::Failed,
                    model_path: Some(trimmed_model.clone()),
                    goal: Some(goal),
                    progress: None,
                    report: None,
                    cached_report_available: false,
                    checkpoint: None,
                    error: Some(format!(
                        "Could not stop the active inference server before benchmarking: {err}"
                    )),
                };
                if let Ok(mut guard) = temp_state.tuner.snapshot.lock() {
                    *guard = failed.clone();
                }
                let _ = app_for_thread.emit("tuner://finished", &failed);
                temp_state
                    .web_panel
                    .broadcast_engine_status(&temp_state.manager.snapshot());
                run_guard.disarm();
                return;
            }
            stopped_active_engine = true;
            let _ = app_for_thread.emit("engine://status", temp_state.manager.snapshot());
            let _ = app_for_thread.emit(
                "system://safety-updated",
                temp_state.system_guard.snapshot(),
            );
        }

        let (effective_goal, run_result) = run_autotune_from_start_options(
            &temp_state,
            Path::new(&trimmed_model),
            goal,
            &start_opts,
            time_budget_secs,
            Arc::clone(&cancel_flag),
            |ev| {
                if let Ok(mut guard) = temp_state.tuner.snapshot.lock() {
                    guard.progress = Some(ev);
                    let snapshot = guard.clone();
                    let _ = app_for_thread.emit("tuner://progress", &snapshot);
                }
            },
        );

        if let Ok(mut cf_guard) = temp_state.tuner.cancel_flag.lock() {
            *cf_guard = None;
        }

        let final_snapshot = match run_result {
            Ok(TunerOutcome::Completed(mut report)) => {
                if stopped_active_engine {
                    report.warnings.push(
                        "Stopped the running inference server before benchmarking so llama-bench could access full memory."
                            .to_owned(),
                    );
                }
                {
                    let (store, next_id) = {
                        let _guard = lock_unpoisoned(&temp_state.profiles_io_lock);
                        let mut store = temp_state.load_profiles_checked();
                        let active = store.resolve_active_profile_id();
                        let next_id = if speedia_core::profile::is_builtin_profile_id(&active) {
                            builtin_id_for_goal(effective_goal).to_owned()
                        } else {
                            active
                        };
                        store.active_profile_id = next_id.clone();
                        if let Err(err) = temp_state.save_profiles_checked(&store) {
                            tracing::warn!(
                                "Failed to persist active profile after autotune: {err}"
                            );
                        }
                        (store, next_id)
                    };
                    sync_tray_from_state(&temp_state, &store);
                    temp_state
                        .web_panel
                        .broadcast_profile_changed(&next_id, false);
                    let _ = app_for_thread.emit(
                        "profiles://active-changed",
                        ProfileChangedEvent {
                            active_profile_id: next_id,
                            restarted: false,
                        },
                    );
                }
                let is_cached = report.saved_to_cache || !report.budget_exhausted;
                let remaining_cp = if report.budget_exhausted {
                    let loaded_cp = {
                        let _guard = lock_unpoisoned(&temp_state.bench_io_lock);
                        temp_state.load_checkpoint_checked()
                    };
                    loaded_cp.map(|cp| summarize_tuner_checkpoint(&cp, true))
                } else {
                    None
                };
                TunerRuntimeSnapshot {
                    state: TunerStateKind::Completed,
                    model_path: Some(trimmed_model.clone()),
                    goal: Some(effective_goal),
                    progress: temp_state.tuner.snapshot().progress,
                    report: Some(*report),
                    cached_report_available: is_cached,
                    checkpoint: remaining_cp,
                    error: None,
                }
            }
            Ok(TunerOutcome::Cancelled { checkpoint }) => TunerRuntimeSnapshot {
                state: TunerStateKind::Cancelled,
                model_path: Some(trimmed_model.clone()),
                goal: Some(effective_goal),
                progress: temp_state.tuner.snapshot().progress,
                report: None,
                cached_report_available: false,
                checkpoint: Some(summarize_tuner_checkpoint(&checkpoint, true)),
                error: None,
            },
            Err(err_msg) => TunerRuntimeSnapshot {
                state: TunerStateKind::Failed,
                model_path: Some(trimmed_model.clone()),
                goal: Some(effective_goal),
                progress: temp_state.tuner.snapshot().progress,
                report: None,
                cached_report_available: false,
                checkpoint: None,
                error: Some(err_msg),
            },
        };

        if let Ok(mut guard) = temp_state.tuner.snapshot.lock() {
            *guard = final_snapshot.clone();
        }
        let _ = app_for_thread.emit("tuner://finished", &final_snapshot);
        temp_state
            .web_panel
            .broadcast_engine_status(&temp_state.manager.snapshot());
        run_guard.disarm();
    });
    tuner_for_store.store_worker_handle(worker_handle);

    Ok(initial_snap)
}

#[tauri::command]
pub(crate) fn cancel_autotune(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
) -> Result<TunerRuntimeSnapshot, String> {
    state.tuner.cancel();
    let snap = state.tuner.snapshot();
    let _ = app_handle.emit("tuner://progress", &snap);
    Ok(snap)
}

pub(crate) fn clear_tuner_checkpoint_for_state(
    state: &AppEngineState,
) -> Result<TunerRuntimeSnapshot, String> {
    {
        let _guard = lock_unpoisoned(&state.bench_io_lock);
        match TunerCheckpoint::remove_file(&state.paths.tuner_checkpoint_path()) {
            Ok(()) => {}
            Err(CoreError::NewerSchema {
                file_name,
                expected,
                found,
            }) => {
                state.record_quarantine_notice(format_newer_schema_notice(
                    &file_name, &found, &expected,
                ));
            }
            Err(err) => {
                tracing::warn!("Failed to remove tuner checkpoint: {err}");
            }
        }
    }
    if let Ok(mut guard) = state.tuner.snapshot.lock() {
        guard.checkpoint = None;
        if guard.state == TunerStateKind::Cancelled {
            guard.state = TunerStateKind::Idle;
        }
    }
    Ok(state.tuner.snapshot())
}

#[tauri::command]
pub(crate) fn clear_tuner_checkpoint(
    state: tauri::State<'_, AppEngineState>,
) -> Result<TunerRuntimeSnapshot, String> {
    clear_tuner_checkpoint_for_state(&state)
}

pub(crate) fn clear_bench_cache_for_state(
    state: &AppEngineState,
) -> Result<TunerRuntimeSnapshot, String> {
    {
        let _guard = lock_unpoisoned(&state.bench_io_lock);
        let mut store = state.load_bench_cache_checked();
        store.clear();
        state.save_bench_cache_checked(&store)?;
    }
    if let Ok(mut guard) = state.tuner.snapshot.lock() {
        guard.cached_report_available = false;
        if guard.report.as_ref().is_some_and(|r| r.from_cache) {
            guard.report = None;
            if guard.state == TunerStateKind::Completed {
                guard.state = TunerStateKind::Idle;
            }
        }
    }
    Ok(state.tuner.snapshot())
}

#[tauri::command]
pub(crate) fn clear_bench_cache(
    state: tauri::State<'_, AppEngineState>,
) -> Result<TunerRuntimeSnapshot, String> {
    clear_bench_cache_for_state(&state)
}
