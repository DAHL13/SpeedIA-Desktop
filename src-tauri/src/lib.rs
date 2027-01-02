//! Tauri desktop application entry point and IPC commands for SpeedIA.

mod commands;
mod dto;
mod startup;
mod state;
#[cfg(test)]
mod tests;
pub mod tray;
mod tray_actions;
mod tuner_controller;
mod validation;
pub mod web_panel;

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use speedia_core::restore::now_unix_ms;
use speedia_engine::{EngineStatus, SpeediaPaths, is_engine_status_active};
use speedia_platform::{Platform, current_platform};
use tauri::{Emitter, Manager};

pub(crate) use crate::commands::engine::lifecycle_options_from_settings;
pub use crate::commands::engine::{
    get_local_router_bridge_status_for_state, preview_command_for_state, restart_engine_for_state,
    set_engine_kind_for_state, set_engine_require_api_key_for_state,
    set_local_router_bridge_for_state,
};
pub use crate::commands::hardware::{collect_hardware_fingerprint, plan_model_for_path};
pub use crate::commands::models::{
    add_model_folder_for_state, remove_model_folder_for_state, scan_models_for_state,
};
pub use crate::commands::ollama::{
    apply_ollama_binary_for_state, build_ollama_discovery_info, preview_ollama_command_for_state,
};
pub use crate::commands::profiles::build_profile_catalog_for_state;
pub(crate) use crate::commands::profiles::{
    WebPanelLaunchError, launch_with_profile_for_web_panel,
};
pub use crate::commands::tuner::{
    export_bench_report_v1_for_state, import_bench_report_v1_from_path_for_state,
    save_bench_report_v1_to_path_for_state,
};
pub use crate::commands::web_panel::configure_web_panel_for_state;
pub use crate::dto::{
    AppInfo, BenchReportExportResponse, CommandPreviewResponse, EngineListResponse,
    HwProfileExportResponse, ImportedBenchReportPreview, LocalRouterBridgeStatus,
    OllamaDiscoveryInfo, PlanModelResponse, ProfileCatalogResponse, ProfileChangedEvent,
    build_app_info,
};
use crate::startup::{prepare_startup_state_with_hooks, show_fatal_startup_error};
pub use crate::state::AppEngineState;
use crate::state::lock_unpoisoned;
use crate::tray::TrayTelemetrySummary;
use crate::tray_actions::tray_entries_from_store;
pub(crate) use crate::tray_actions::tray_should_restart_last_engine;
pub use crate::tray_actions::{launch_active_profile_from_tray, switch_profile_from_tray};
pub use crate::tuner_controller::{
    TunerCheckpointOptions, TunerCheckpointSummary, TunerController, TunerRuntimeSnapshot,
    TunerStartOptions, TunerStateKind,
};
pub(crate) use crate::validation::validate_ipc_local_path;

/// Launches the SpeedIA Tauri desktop runtime.
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .try_init();

    let platform: Arc<dyn Platform> = Arc::from(current_platform());
    let Some(state) = prepare_startup_state_with_hooks(
        SpeediaPaths::resolve,
        SpeediaPaths::ensure_dirs_with_warnings,
        platform,
        show_fatal_startup_error,
    ) else {
        std::process::exit(1);
    };

    // Clean-room single-instance exclusion (replaces tauri-plugin-single-instance to eliminate
    // `zbus` / `RUSTSEC-2026-0724`). Distinct namespace from `EngineManager`'s InstanceLock.
    let _app_lock = match speedia_platform::InstanceLock::try_acquire_app(&state.paths.config_dir) {
        Ok(lock) => lock,
        Err(speedia_platform::PlatformError::InstanceAlreadyRunning(_)) => {
            let _ = speedia_platform::write_app_focus_signal(
                &state.paths.app_focus_signal_path(),
                now_unix_ms(),
            );
            tracing::info!("SpeedIA is already running; requested focus on existing window.");
            return;
        }
        Err(err) => {
            let msg =
                format!("SpeedIA could not acquire its single-instance lock.\n\nCause: {err}");
            show_fatal_startup_error("SpeedIA — Startup Error", &msg);
            std::process::exit(1);
        }
    };
    let focus_signal_path = state.paths.app_focus_signal_path();
    let _ = speedia_platform::take_app_focus_signal(&focus_signal_path);

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(state)
        .setup(move |app| {
            let state = app.state::<AppEngineState>();
            *lock_unpoisoned(&state.app_handle) = Some(app.handle().clone());

            let focus_handle = app.handle().clone();
            let focus_exiting = Arc::clone(&state.exiting);
            let focus_path = focus_signal_path.clone();
            let _ = std::thread::Builder::new()
                .name("speedia-focus-watcher".to_owned())
                .spawn(move || {
                    while !focus_exiting.load(Ordering::SeqCst) {
                        if speedia_platform::take_app_focus_signal(&focus_path)
                            && let Some(window) = focus_handle.get_webview_window("main")
                        {
                            let _ = window.unminimize();
                            let _ = window.show();
                            let _ = window.set_focus();
                        }
                        std::thread::sleep(Duration::from_millis(250));
                    }
                });

            let startup_recovery = state.system_guard.recover_on_startup();
            if startup_recovery.found_pending_entries {
                if startup_recovery.recovered {
                    tracing::warn!(
                        "Recovered {} system setting(s) after unexpected previous shutdown",
                        startup_recovery.restored_actions.len()
                    );
                } else {
                    tracing::warn!(
                        "Detected pending restore journal entries (remaining={})",
                        startup_recovery.remaining_entries
                    );
                }
            }

            if state.platform.supports_tray() {
                let initial_store = state.load_profiles_checked();
                let initial_active = initial_store.resolve_active_profile_id();
                let initial_entries = tray_entries_from_store(&initial_store);
                match tray::setup_tray(
                    app,
                    Arc::clone(&state.exiting),
                    initial_active,
                    initial_entries,
                ) {
                    Ok(controller) => {
                        if let Ok(mut tray_guard) = state.tray.lock() {
                            *tray_guard = Some(controller);
                        }
                    }
                    Err(err) => {
                        tracing::warn!("Could not initialize system tray icon: {err}");
                    }
                }
            }

            let status_handle = app.handle().clone();
            let guard_for_status = Arc::clone(&state.system_guard);
            let manager_for_status = Arc::clone(&state.manager);
            let telemetry_for_status = Arc::clone(&state.telemetry);
            let web_panel_for_status = Arc::clone(&state.web_panel);
            let exiting_for_status = Arc::clone(&state.exiting);
            let tray_for_status = Arc::clone(&state.tray);

            state.manager.set_status_listener(Arc::new(move |snapshot| {
                if exiting_for_status.load(Ordering::SeqCst) {
                    return;
                }
                telemetry_for_status.set_engine_active(is_engine_status_active(&snapshot.status));
                web_panel_for_status.broadcast_engine_status(snapshot);
                let _ = status_handle.emit("engine://status", snapshot);
                let _ = status_handle.emit("system://safety-updated", guard_for_status.snapshot());

                let tray_clone = tray_for_status
                    .lock()
                    .ok()
                    .and_then(|g| g.as_ref().cloned());
                if let Some(tray) = tray_clone {
                    let mgr = Arc::clone(&manager_for_status);
                    let guard = Arc::clone(&guard_for_status);
                    let exiting = Arc::clone(&exiting_for_status);
                    tauri::async_runtime::spawn_blocking(move || {
                        if !exiting.load(Ordering::SeqCst) {
                            let modified_plan = guard.active_modified_power_plan_name();
                            tray.sync(&mgr.snapshot().status, modified_plan.as_deref());
                        }
                    });
                }
            }));

            let web_panel_for_telemetry = Arc::clone(&state.web_panel);
            let exiting_for_web_telemetry = Arc::clone(&state.exiting);
            state.telemetry.set_web_listener(Arc::new(move |sample| {
                if !exiting_for_web_telemetry.load(Ordering::SeqCst) {
                    web_panel_for_telemetry.broadcast_telemetry(sample);
                }
            }));

            let telemetry_handle = app.handle().clone();
            let tray_for_telemetry = Arc::clone(&state.tray);
            let guard_for_telemetry = Arc::clone(&state.system_guard);
            let exiting_for_telemetry = Arc::clone(&state.exiting);
            state
                .telemetry
                .set_listener(Arc::new(move |sample, panel_visible| {
                    if exiting_for_telemetry.load(Ordering::SeqCst) {
                        return;
                    }
                    if panel_visible {
                        let _ = telemetry_handle.emit("telemetry://sample", sample);
                    }
                    if is_engine_status_active(&sample.engine_status) {
                        let tray_clone = tray_for_telemetry
                            .lock()
                            .ok()
                            .and_then(|g| g.as_ref().cloned());
                        if let Some(tray) = tray_clone {
                            let status = sample.engine_status.clone();
                            let summary = TrayTelemetrySummary {
                                tokens_per_sec: sample.tokens_per_sec.as_option().copied(),
                                ram_used_bytes: sample
                                    .engine_ram_bytes
                                    .or_else(|| sample.system_ram_used_bytes.as_option().copied()),
                            };
                            let guard = Arc::clone(&guard_for_telemetry);
                            let exiting = Arc::clone(&exiting_for_telemetry);
                            tauri::async_runtime::spawn_blocking(move || {
                                if !exiting.load(Ordering::SeqCst) {
                                    let modified_plan = guard.active_modified_power_plan_name();
                                    tray.update_telemetry(
                                        &status,
                                        Some(summary),
                                        modified_plan.as_deref(),
                                    );
                                }
                            });
                        }
                    }
                }));

            let log_handle = app.handle().clone();
            let web_panel_for_logs = Arc::clone(&state.web_panel);
            state.manager.set_log_listener(Arc::new(move |entry| {
                web_panel_for_logs.broadcast_log(entry);
                let _ = log_handle.emit("engine://log", entry);
            }));

            let startup_settings = state.load_settings_checked();
            if startup_settings.web_panel_enabled
                && let Err(err) = state
                    .web_panel
                    .start(state.inner().clone(), startup_settings.web_panel_port)
            {
                tracing::warn!("Could not start local web panel on startup: {err}");
            }

            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event
                && window.label() == "main"
            {
                let state = window.state::<AppEngineState>();
                let status = state.manager.snapshot().status;
                let engine_active = matches!(
                    status,
                    EngineStatus::Starting
                        | EngineStatus::Running { .. }
                        | EngineStatus::Unhealthy { .. }
                );
                let is_active = engine_active || state.tuner.is_running();
                let has_tray = state.tray.lock().ok().is_some_and(|g| g.is_some());
                if has_tray && !state.exiting.load(Ordering::SeqCst) && is_active {
                    api.prevent_close();
                    state.telemetry.set_panel_visible(false);
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::hardware::get_app_info,
            commands::hardware::detect_hardware,
            commands::hardware::export_hw_profile_v1,
            commands::hardware::get_model_size_recommendation,
            commands::hardware::plan_model,
            commands::hardware::pick_model_file,
            commands::engine::list_engines,
            commands::engine::set_engine_kind,
            commands::engine::set_engine_require_api_key,
            commands::engine::get_active_engine_api_key,
            commands::engine::get_local_router_bridge_status,
            commands::engine::set_local_router_bridge,
            commands::ollama::get_ollama_status,
            commands::ollama::pick_ollama_binary,
            commands::ollama::clear_ollama_binary,
            commands::engine::select_engine,
            commands::engine::pick_custom_engine_binary,
            commands::engine::clear_custom_engine_path,
            commands::engine::fetch_llama_releases,
            commands::engine::download_llama_release,
            commands::engine::accept_managed_engine,
            commands::engine::probe_engine,
            commands::engine::preview_engine_command,
            commands::ollama::preview_ollama_command,
            commands::engine::start_engine,
            commands::ollama::start_ollama_engine,
            commands::engine::stop_engine,
            commands::engine::restart_engine,
            commands::engine::get_engine_status,
            commands::engine::get_engine_logs,
            commands::engine::clear_engine_logs,
            commands::safety::get_system_safety_status,
            commands::safety::update_system_safety_settings,
            commands::safety::run_startup_recovery,
            commands::safety::dismiss_recovery_notice,
            commands::safety::get_quarantine_notices,
            commands::safety::dismiss_quarantine_notices,
            commands::safety::clear_dry_run_log,
            commands::safety::set_ui_language,
            commands::profiles::get_param_catalog,
            commands::profiles::list_profiles,
            commands::profiles::set_active_profile,
            commands::profiles::save_custom_profile,
            commands::profiles::delete_custom_profile,
            commands::profiles::export_profile_json,
            commands::profiles::import_profile_json,
            commands::profiles::launch_with_profile,
            commands::tuner::get_tuner_status,
            commands::tuner::start_autotune,
            commands::tuner::cancel_autotune,
            commands::tuner::clear_tuner_checkpoint,
            commands::tuner::clear_bench_cache,
            commands::tuner::export_bench_report_v1,
            commands::tuner::save_bench_report_v1_dialog,
            commands::tuner::import_bench_report_v1_dialog,
            commands::models::add_model_folder,
            commands::models::remove_model_folder,
            commands::models::scan_models,
            commands::models::list_models,
            commands::telemetry::set_telemetry_panel_visible,
            commands::telemetry::get_telemetry_snapshot,
            commands::web_panel::get_web_panel_status,
            commands::web_panel::configure_web_panel,
            commands::web_panel::generate_web_panel_link,
            commands::web_panel::generate_web_panel_chat_link,
            commands::web_panel::rotate_web_panel_token,
            commands::safety::get_onboarding_completed,
            commands::safety::set_onboarding_completed
        ])
        .build(tauri::generate_context!());

    let app = match app {
        Ok(app) => app,
        Err(err) => {
            show_fatal_startup_error(
                "SpeedIA — Startup Error",
                &format!("SpeedIA failed to initialize its application window.\n\nCause: {err}"),
            );
            std::process::exit(1);
        }
    };

    app.run(|app_handle, event| {
        if let tauri::RunEvent::Exit = event {
            let state = app_handle.state::<AppEngineState>();
            state.exiting.store(true, Ordering::SeqCst);
            state.web_panel.shutdown();
            state.telemetry.shutdown();
            state.tuner.cancel();
            state.tuner.join_with_timeout(Duration::from_secs(3));
            let _ = state.manager.stop();
            let _ = state.system_guard.restore_all();
        }
    });
}
