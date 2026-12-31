use std::path::{Path, PathBuf};
use std::sync::Arc;

use speedia_core::engine_config::{CommandBuildResult, EngineConfig, build_command};
use speedia_core::restore::{ProcessPriority, SystemTuningOptions};
use speedia_engine::{
    AutoRestartConfig, EngineError, EngineKind, EngineManager, EngineProbeResult,
    EngineRuntimeSnapshot, EngineSettings, InstalledEngineEntry, LifecycleOptions, LogSnapshot,
    ReleaseAssetOption, ReleaseCatalog, SpeediaPaths, TargetArch, TargetOs,
    accept_installed_engine, detect_local_router_installed, discover_engines,
    download_and_install_asset, fetch_llama_release_catalog, is_engine_session_file_present,
    resolve_active_server_binary, resolve_server_binary, server_exe_name, validate_asset_name,
    validate_release_tag,
};
use speedia_platform::SystemGuard;
use tauri_plugin_dialog::DialogExt;

use crate::commands::hardware::collect_hardware_for_platform;
use crate::commands::ollama::{
    build_ollama_discovery_info_for_state, populate_ollama_size_estimates,
};
use crate::dto::{CommandPreviewResponse, EngineListResponse, LocalRouterBridgeStatus};
use crate::state::{AppEngineState, lock_unpoisoned};
use crate::tray::TrayLanguage;
use crate::tuner_controller::TunerController;
use crate::validation::{MAX_ENGINE_LOGS_LIMIT, validate_ipc_local_path};

/// Previews the exact `llama-server` command for `config`, using probed flags if a binary exists.
pub fn preview_command_for_state(
    state: &AppEngineState,
    binary_path: Option<&Path>,
    config: &EngineConfig,
) -> Result<CommandPreviewResponse, String> {
    preview_command_with_manager(&state.paths, &state.manager, binary_path, config)
        .map(CommandPreviewResponse::from)
}

pub(crate) fn preview_command_with_manager(
    paths: &SpeediaPaths,
    manager: &EngineManager,
    binary_path: Option<&Path>,
    config: &EngineConfig,
) -> Result<CommandBuildResult, String> {
    let resolved = resolve_active_server_binary(paths, binary_path).ok();

    if let Some(bin) = resolved {
        manager
            .preview_command(&bin, config)
            .map_err(|err| err.to_string())
    } else {
        let fallback_bin = server_exe_name();
        build_command(fallback_bin, config, None).map_err(|err| err.to_string())
    }
}

pub(crate) fn lifecycle_options_from_settings(
    settings: &EngineSettings,
    guard: &SystemGuard,
) -> LifecycleOptions {
    LifecycleOptions {
        idle_timeout_secs: settings.idle_timeout_secs,
        auto_restart: AutoRestartConfig {
            enabled: settings.auto_restart,
            max_attempts: settings.max_restart_attempts,
            backoff_ms: 500,
        },
        startup_timeout_secs: 120,
        system_tuning: SystemTuningOptions {
            switch_power_plan: settings.switch_power_plan,
            switch_power_plan_on_battery: settings.switch_power_plan_on_battery,
            process_priority: settings.process_priority,
            dry_run: settings.system_dry_run || guard.is_dry_run(),
        },
        require_api_key: settings.require_api_key,
        allow_local_router_bridge: settings.allow_local_router_bridge,
    }
}

pub(crate) fn build_engine_list_response(
    state: &AppEngineState,
    settings: EngineSettings,
    probe_live_ollama: bool,
) -> EngineListResponse {
    let engines = discover_engines(&state.paths, &settings);
    let mut ollama = build_ollama_discovery_info_for_state(state, &settings, probe_live_ollama);
    let hw = collect_hardware_for_platform(state.platform.as_ref(), &state.paths, None);
    populate_ollama_size_estimates(&mut ollama, &hw);
    EngineListResponse {
        engines,
        settings,
        ollama,
    }
}

/// Persists the preferred inference engine backend (`llama_cpp` or `ollama`).
pub fn set_engine_kind_for_state(
    state: &AppEngineState,
    kind: EngineKind,
) -> Result<EngineListResponse, String> {
    let settings = {
        let _guard = lock_unpoisoned(&state.settings_io_lock);
        let mut settings = state.load_settings_checked();
        settings.active_engine_kind = kind;
        state.save_settings_checked(&settings)?;
        settings
    };
    state
        .web_panel
        .broadcast_engine_status(&state.manager.snapshot());
    Ok(build_engine_list_response(
        state,
        settings,
        kind == EngineKind::Ollama,
    ))
}

#[tauri::command]
pub(crate) async fn list_engines(
    state: tauri::State<'_, AppEngineState>,
) -> Result<EngineListResponse, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let settings = temp_state.load_settings_checked();
        let probe_live = settings.active_engine_kind == EngineKind::Ollama
            || temp_state.manager.snapshot().engine_kind == EngineKind::Ollama;
        Ok(build_engine_list_response(
            &temp_state,
            settings,
            probe_live,
        ))
    })
    .await
    .map_err(|err| format!("Engine listing task failed: {err}"))?
}

#[tauri::command]
pub(crate) async fn set_engine_kind(
    state: tauri::State<'_, AppEngineState>,
    kind: EngineKind,
) -> Result<EngineListResponse, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || set_engine_kind_for_state(&temp_state, kind))
        .await
        .map_err(|err| format!("Switching engine backend failed: {err}"))?
}

/// Persists whether `llama-server` requires an ephemeral per-session API key (SPD-01).
pub fn set_engine_require_api_key_for_state(
    state: &AppEngineState,
    require_api_key: bool,
) -> Result<EngineListResponse, String> {
    let updated = {
        let _guard = lock_unpoisoned(&state.settings_io_lock);
        let mut settings = state.load_settings_checked();
        settings.require_api_key = require_api_key;
        state.save_settings_checked(&settings)?;
        settings
    };
    Ok(build_engine_list_response(state, updated, false))
}

#[tauri::command]
pub(crate) async fn set_engine_require_api_key(
    state: tauri::State<'_, AppEngineState>,
    require_api_key: bool,
) -> Result<EngineListResponse, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        set_engine_require_api_key_for_state(&temp_state, require_api_key)
    })
    .await
    .map_err(|err| format!("Updating API key setting failed: {err}"))?
}

/// Returns the ephemeral API key for the active `llama-server` session (desktop-only IPC).
/// Never exposed over the local web panel HTTP boundary (SPD-01).
#[tauri::command]
pub(crate) fn get_active_engine_api_key(state: tauri::State<'_, AppEngineState>) -> Option<String> {
    state.manager.active_api_key()
}

pub(crate) fn build_local_router_bridge_status(
    state: &AppEngineState,
    settings: &EngineSettings,
) -> LocalRouterBridgeStatus {
    LocalRouterBridgeStatus {
        enabled: settings.allow_local_router_bridge,
        router_detected: detect_local_router_installed(),
        session_file_active: state.manager.snapshot().router_bridge_active
            && is_engine_session_file_present(&state.paths),
        desktop_portable: state.paths.portable,
    }
}

/// Reads the current opt-in local SpeedIA Router bridge status (desktop-only IPC).
pub fn get_local_router_bridge_status_for_state(state: &AppEngineState) -> LocalRouterBridgeStatus {
    let settings = state.load_settings_synchronized();
    build_local_router_bridge_status(state, &settings)
}

/// Persists `allow_local_router_bridge` and applies it immediately to any active engine.
pub fn set_local_router_bridge_for_state(
    state: &AppEngineState,
    enabled: bool,
) -> Result<LocalRouterBridgeStatus, String> {
    let _coord = lock_unpoisoned(&state.engine_lifecycle_coord);
    let settings = {
        let _guard = lock_unpoisoned(&state.settings_io_lock);
        let mut settings = state.load_settings_checked();
        settings.allow_local_router_bridge = enabled;
        state.save_settings_checked(&settings)?;
        settings
    };
    let _ = state.manager.set_router_bridge_enabled(enabled);
    Ok(build_local_router_bridge_status(state, &settings))
}

#[tauri::command]
pub(crate) async fn get_local_router_bridge_status(
    state: tauri::State<'_, AppEngineState>,
) -> Result<LocalRouterBridgeStatus, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        Ok(get_local_router_bridge_status_for_state(&temp_state))
    })
    .await
    .map_err(|err| format!("Reading local router bridge status failed: {err}"))?
}

#[tauri::command]
pub(crate) async fn set_local_router_bridge(
    state: tauri::State<'_, AppEngineState>,
    enabled: bool,
) -> Result<LocalRouterBridgeStatus, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        set_local_router_bridge_for_state(&temp_state, enabled)
    })
    .await
    .map_err(|err| format!("Updating local router bridge setting failed: {err}"))?
}

#[tauri::command]
pub(crate) async fn select_engine(
    state: tauri::State<'_, AppEngineState>,
    selected_id: Option<String>,
) -> Result<EngineListResponse, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = lock_unpoisoned(&temp_state.settings_io_lock);
        let mut settings = temp_state.load_settings_checked();
        let trimmed_id = selected_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if let Some(id) = &trimmed_id {
            let discovered = discover_engines(&temp_state.paths, &settings);
            if !discovered.iter().any(|e| &e.id == id) {
                return Err(format!("Engine '{id}' was not found."));
            }
        }
        settings.selected_engine_id = trimmed_id;
        temp_state.save_settings_checked(&settings)?;
        Ok(build_engine_list_response(&temp_state, settings, false))
    })
    .await
    .map_err(|err| format!("Saving engine selection failed: {err}"))?
}

#[tauri::command]
pub(crate) async fn pick_custom_engine_binary(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
) -> Result<Option<EngineListResponse>, String> {
    let temp_state = state.inner().clone();
    let lang = *lock_unpoisoned(&state.ui_language);
    let filter_name = match lang {
        TrayLanguage::Es => "Ejecutable llama-server",
        TrayLanguage::En => "llama-server executable",
    };
    tauri::async_runtime::spawn_blocking(move || {
        let dialog = if cfg!(target_os = "windows") {
            app_handle.dialog().file().add_filter(filter_name, &["exe"])
        } else {
            app_handle.dialog().file()
        };
        let Some(selected) = dialog.blocking_pick_file() else {
            return Ok(None);
        };
        let path = selected
            .into_path()
            .map_err(|err| format!("Unsupported file path returned by dialog: {err}"))?;
        validate_ipc_local_path(&path, "binary_path")?;
        let resolved = resolve_server_binary(&path).ok_or_else(|| {
            format!(
                "Selected file must be a local '{}' executable.",
                server_exe_name()
            )
        })?;
        let _guard = lock_unpoisoned(&temp_state.settings_io_lock);
        let mut settings = temp_state.load_settings_checked();
        settings.custom_binary_path = Some(resolved);
        settings.selected_engine_id = Some("custom:user".to_owned());
        temp_state.save_settings_checked(&settings)?;
        Ok(Some(build_engine_list_response(
            &temp_state,
            settings,
            false,
        )))
    })
    .await
    .map_err(|err| format!("Selecting custom engine binary failed: {err}"))?
}

#[tauri::command]
pub(crate) async fn clear_custom_engine_path(
    state: tauri::State<'_, AppEngineState>,
) -> Result<EngineListResponse, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = lock_unpoisoned(&temp_state.settings_io_lock);
        let mut settings = temp_state.load_settings_checked();
        settings.custom_binary_path = None;
        if settings.selected_engine_id.as_deref() == Some("custom:user") {
            settings.selected_engine_id = None;
        }
        temp_state.save_settings_checked(&settings)?;
        Ok(build_engine_list_response(&temp_state, settings, false))
    })
    .await
    .map_err(|err| format!("Clearing custom engine path failed: {err}"))?
}

pub(crate) fn resolve_release_asset_from_catalog(
    catalog: &ReleaseCatalog,
    tag: &str,
    asset_name: &str,
) -> Result<ReleaseAssetOption, EngineError> {
    validate_release_tag(tag)?;
    validate_asset_name(asset_name)?;
    if catalog.tag != tag {
        return Err(EngineError::NotFound {
            engine: format!("release tag '{tag}'"),
        });
    }
    catalog
        .assets
        .iter()
        .find(|opt| opt.tag == tag && opt.asset_name == asset_name)
        .cloned()
        .ok_or_else(|| EngineError::NotFound {
            engine: format!("{tag}/{asset_name}"),
        })
}

#[tauri::command]
pub(crate) async fn fetch_llama_releases(
    state: tauri::State<'_, AppEngineState>,
) -> Result<ReleaseCatalog, String> {
    let cache = Arc::clone(&state.cached_release_catalog);
    tauri::async_runtime::spawn_blocking(move || {
        let os = TargetOs::current().map_err(|err| err.to_string())?;
        let arch = TargetArch::current().map_err(|err| err.to_string())?;
        let catalog = fetch_llama_release_catalog(os, arch).map_err(|err| err.to_string())?;
        if let Ok(mut guard) = cache.lock() {
            *guard = Some(catalog.clone());
        }
        Ok(catalog)
    })
    .await
    .map_err(|err| format!("Release query task failed: {err}"))?
}

#[tauri::command]
pub(crate) async fn download_llama_release(
    state: tauri::State<'_, AppEngineState>,
    tag: String,
    asset_name: String,
) -> Result<InstalledEngineEntry, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        validate_release_tag(&tag).map_err(|err| err.to_string())?;
        validate_asset_name(&asset_name).map_err(|err| err.to_string())?;

        let _dl_guard = temp_state
            .download_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        let cached_match = temp_state
            .cached_release_catalog
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().cloned())
            .and_then(|cat| resolve_release_asset_from_catalog(&cat, &tag, &asset_name).ok());

        let option = match cached_match {
            Some(opt) => opt,
            None => {
                let os = TargetOs::current().map_err(|err| err.to_string())?;
                let arch = TargetArch::current().map_err(|err| err.to_string())?;
                let fresh = fetch_llama_release_catalog(os, arch).map_err(|err| err.to_string())?;
                if let Ok(mut guard) = temp_state.cached_release_catalog.lock() {
                    *guard = Some(fresh.clone());
                }
                resolve_release_asset_from_catalog(&fresh, &tag, &asset_name)
                    .map_err(|err| err.to_string())?
            }
        };

        let entry = download_and_install_asset(&temp_state.paths, &option)
            .map_err(|err| err.to_string())?;
        {
            let _guard = lock_unpoisoned(&temp_state.settings_io_lock);
            let mut settings = temp_state.load_settings_checked();
            settings.selected_engine_id = Some(entry.id.clone());
            if let Err(err) = temp_state.save_settings_checked(&settings) {
                tracing::warn!(
                    "Failed to persist selected downloaded engine in engine.json: {err}"
                );
            }
        }
        Ok(entry)
    })
    .await
    .map_err(|err| format!("Download task failed: {err}"))?
}

pub(crate) fn accept_managed_engine_for_state(
    state: &AppEngineState,
    id: &str,
) -> Result<InstalledEngineEntry, String> {
    let _dl_guard = lock_unpoisoned(&state.download_lock);
    accept_installed_engine(&state.paths, id).map_err(|err| err.to_string())
}

#[tauri::command]
pub(crate) async fn accept_managed_engine(
    state: tauri::State<'_, AppEngineState>,
    id: String,
) -> Result<InstalledEngineEntry, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || accept_managed_engine_for_state(&temp_state, &id))
        .await
        .map_err(|err| format!("Accept task failed: {err}"))?
}

#[tauri::command]
pub(crate) async fn probe_engine(
    state: tauri::State<'_, AppEngineState>,
) -> Result<EngineProbeResult, String> {
    let paths = state.paths.clone();
    let manager = Arc::clone(&state.manager);
    tauri::async_runtime::spawn_blocking(move || {
        let bin = resolve_active_server_binary(&paths, None).map_err(|e| e.to_string())?;
        manager.probe_cached(&bin).map_err(|e| e.to_string())
    })
    .await
    .map_err(|err| format!("Engine probe task failed: {err}"))?
}

#[tauri::command]
pub(crate) async fn preview_engine_command(
    state: tauri::State<'_, AppEngineState>,
    config: EngineConfig,
) -> Result<CommandPreviewResponse, String> {
    let paths = state.paths.clone();
    let manager = Arc::clone(&state.manager);
    tauri::async_runtime::spawn_blocking(move || {
        if !config.model_path.trim().is_empty() {
            validate_ipc_local_path(Path::new(&config.model_path), "model_path")?;
        }
        preview_command_with_manager(&paths, &manager, None, &config)
            .map(CommandPreviewResponse::from)
    })
    .await
    .map_err(|err| format!("Command preview task failed: {err}"))?
}

pub(crate) fn ensure_tuner_not_running(tuner: &TunerController) -> Result<(), String> {
    if tuner.is_running() {
        return Err(
            "Cannot start or restart the inference server while optimization (llama-bench) is running. Wait for it to finish or cancel optimization first."
                .to_owned(),
        );
    }
    Ok(())
}

pub(crate) fn start_engine_blocking(
    state: &AppEngineState,
    config: EngineConfig,
    options: LifecycleOptions,
    priority_override: Option<ProcessPriority>,
) -> Result<EngineRuntimeSnapshot, String> {
    let _coord = lock_unpoisoned(&state.engine_lifecycle_coord);
    start_engine_blocking_coordinated(state, config, options, priority_override)
}

pub(crate) fn start_engine_blocking_coordinated(
    state: &AppEngineState,
    config: EngineConfig,
    mut options: LifecycleOptions,
    priority_override: Option<ProcessPriority>,
) -> Result<EngineRuntimeSnapshot, String> {
    ensure_tuner_not_running(&state.tuner)?;
    config.validate().map_err(|err| err.to_string())?;
    options.validate().map_err(|err| err.to_string())?;
    validate_ipc_local_path(Path::new(&config.model_path), "model_path")?;
    let bin = resolve_active_server_binary(&state.paths, None).map_err(|e| e.to_string())?;

    let settings = {
        let _guard = lock_unpoisoned(&state.settings_io_lock);
        let mut settings = state.load_settings_checked();
        settings.active_engine_kind = EngineKind::LlamaCpp;
        settings.host = config.host.clone();
        settings.port = config.port;
        settings.idle_timeout_secs = options.idle_timeout_secs;
        settings.auto_restart = options.auto_restart.enabled;
        settings.max_restart_attempts = options.auto_restart.max_attempts;
        settings.switch_power_plan = options.system_tuning.switch_power_plan;
        settings.switch_power_plan_on_battery = options.system_tuning.switch_power_plan_on_battery;
        // Preserve the user's global priority preference when a profile supplies a per-launch override.
        if priority_override.is_none() {
            settings.process_priority = options.system_tuning.process_priority;
        }
        settings.system_dry_run = options.system_tuning.dry_run || state.system_guard.is_dry_run();
        if !config.model_path.trim().is_empty() {
            settings.last_model_path = Some(PathBuf::from(&config.model_path));
        }
        if let Err(err) = state.save_settings_checked(&settings) {
            tracing::warn!("Failed to persist engine settings before launch: {err}");
        }
        settings
    };

    state.system_guard.set_preferences(
        settings.switch_power_plan,
        settings.switch_power_plan_on_battery,
        settings.process_priority,
        settings.system_dry_run,
    );
    options.system_tuning = SystemTuningOptions {
        switch_power_plan: settings.switch_power_plan,
        switch_power_plan_on_battery: settings.switch_power_plan_on_battery,
        process_priority: priority_override.unwrap_or(settings.process_priority),
        dry_run: options.system_tuning.dry_run || settings.system_dry_run,
    };
    options.allow_local_router_bridge = settings.allow_local_router_bridge;

    state
        .manager
        .start(&bin, config, options)
        .map_err(|err| err.to_string())
}

#[tauri::command]
pub(crate) async fn start_engine(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
    config: EngineConfig,
    options: LifecycleOptions,
) -> Result<EngineRuntimeSnapshot, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        // `manager.start` already emits `system://safety-updated` via the status listener.
        let _ = &app_handle;
        start_engine_blocking(&temp_state, config, options, None)
    })
    .await
    .map_err(|err| format!("Engine start task failed: {err}"))?
}

#[tauri::command]
pub(crate) async fn stop_engine(
    state: tauri::State<'_, AppEngineState>,
) -> Result<EngineRuntimeSnapshot, String> {
    let manager = Arc::clone(&state.manager);
    tauri::async_runtime::spawn_blocking(move || manager.stop().map_err(|err| err.to_string()))
        .await
        .map_err(|err| format!("Engine stop task failed: {err}"))?
}

/// Restarts the last launched engine only when it matches the currently selected engine kind (H6-03).
pub fn restart_engine_for_state(state: &AppEngineState) -> Result<EngineRuntimeSnapshot, String> {
    let _coord = lock_unpoisoned(&state.engine_lifecycle_coord);
    ensure_tuner_not_running(&state.tuner)?;
    let settings = state.load_settings_checked();
    let snap = state.manager.snapshot();
    if snap.binary_path.is_some() && snap.engine_kind != settings.active_engine_kind {
        return Err(
            "Selected engine changed since the last launch. Use Launch to start the selected engine instead of Restart."
                .to_owned(),
        );
    }
    let options = lifecycle_options_from_settings(&settings, &state.system_guard);
    state
        .manager
        .restart_with_options(options)
        .map_err(|err| err.to_string())
}

#[tauri::command]
pub(crate) async fn restart_engine(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
) -> Result<EngineRuntimeSnapshot, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _ = &app_handle;
        restart_engine_for_state(&temp_state)
    })
    .await
    .map_err(|err| format!("Engine restart task failed: {err}"))?
}

#[tauri::command]
pub(crate) fn get_engine_status(state: tauri::State<'_, AppEngineState>) -> EngineRuntimeSnapshot {
    state.manager.snapshot()
}

#[tauri::command]
pub(crate) fn get_engine_logs(
    state: tauri::State<'_, AppEngineState>,
    since_seq: Option<u64>,
    limit: Option<usize>,
) -> LogSnapshot {
    let bounded = limit.unwrap_or(500).clamp(1, MAX_ENGINE_LOGS_LIMIT);
    state.manager.logs_since(since_seq, bounded)
}

#[tauri::command]
pub(crate) fn clear_engine_logs(state: tauri::State<'_, AppEngineState>) {
    state.manager.clear_log_buffer();
}
