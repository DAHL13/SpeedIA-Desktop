use std::path::PathBuf;
use std::time::Duration;

use speedia_core::engine_config::EngineConfig;
use speedia_core::hardware::HardwareFingerprint;
use speedia_core::planner::estimate_fit_by_file_size;
use speedia_core::profile::{builtin_goal_for_id, builtin_id_for_goal};
use speedia_core::restore::SystemTuningOptions;
use speedia_engine::{
    DEFAULT_HOST, DEFAULT_OLLAMA_PORT, EngineKind, EngineRuntimeSnapshot, EngineSettings,
    LifecycleOptions, build_ollama_env, discover_local_ollama_models, discover_ollama_binary,
    fetch_ollama_models, ollama_exe_name, probe_ollama_version, resolve_ollama_binary,
    validate_ollama_model_name,
};
use tauri_plugin_dialog::DialogExt;

use crate::commands::engine::{build_engine_list_response, ensure_tuner_not_running};
use crate::commands::hardware::collect_hardware_for_platform;
use crate::dto::{CommandPreviewResponse, EngineListResponse, OllamaDiscoveryInfo};
use crate::state::{AppEngineState, lock_unpoisoned};
use crate::tray::TrayLanguage;
use crate::validation::validate_ipc_local_path;

/// Collects installation status, version, and local models for the Ollama backend.
pub fn build_ollama_discovery_info(
    settings: &EngineSettings,
    probe_live_api: bool,
) -> OllamaDiscoveryInfo {
    build_ollama_discovery_info_inner(settings, probe_live_api, None)
}

pub(crate) fn build_ollama_discovery_info_for_state(
    state: &AppEngineState,
    settings: &EngineSettings,
    probe_live_api: bool,
) -> OllamaDiscoveryInfo {
    build_ollama_discovery_info_inner(settings, probe_live_api, Some(state))
}

pub(crate) fn build_ollama_discovery_info_inner(
    settings: &EngineSettings,
    probe_live_api: bool,
    state: Option<&AppEngineState>,
) -> OllamaDiscoveryInfo {
    let port = if settings.ollama_port == 0 {
        DEFAULT_OLLAMA_PORT
    } else {
        settings.ollama_port
    };
    let binary_path = discover_ollama_binary(settings.ollama_binary_path.as_deref());
    let version = binary_path.as_deref().and_then(|bin| match state {
        Some(st) => st.probe_ollama_version_cached(bin),
        None => probe_ollama_version(bin).ok().flatten(),
    });
    let (server_running, models) = if probe_live_api {
        match fetch_ollama_models(DEFAULT_HOST, port, Duration::from_millis(600)) {
            Ok(live) => (true, live),
            Err(_) => (false, discover_local_ollama_models(None)),
        }
    } else {
        (false, discover_local_ollama_models(None))
    };
    OllamaDiscoveryInfo {
        installed: binary_path.is_some(),
        binary_path,
        version,
        models,
        port,
        selected_model: settings.ollama_model.clone(),
        server_running,
    }
}

pub(crate) fn populate_ollama_size_estimates(
    info: &mut OllamaDiscoveryInfo,
    hardware: &HardwareFingerprint,
) {
    for model in &mut info.models {
        model.size_fit_estimate = estimate_fit_by_file_size(hardware, model.size_bytes);
    }
}

/// Previews the exact `ollama serve` command and `OLLAMA_*` environment variables for `config`.
pub fn preview_ollama_command_for_state(
    state: &AppEngineState,
    config: &EngineConfig,
    model_name: Option<&str>,
    idle_timeout_secs: Option<u64>,
) -> Result<CommandPreviewResponse, String> {
    let settings = state.load_settings_checked();
    let binary = discover_ollama_binary(settings.ollama_binary_path.as_deref())
        .unwrap_or_else(|| PathBuf::from(ollama_exe_name()));
    let trimmed_model = model_name.map(str::trim).filter(|s| !s.is_empty());
    let built = build_ollama_env(
        &binary.to_string_lossy(),
        config,
        trimmed_model,
        idle_timeout_secs,
    )
    .map_err(|err| err.to_string())?;
    Ok(CommandPreviewResponse {
        args: built.args,
        command_line: built.command_line,
        omitted_flags: built.omitted_flags,
        env_vars: built.env_vars,
    })
}

pub(crate) fn resolve_profile_ollama_config(
    state: &AppEngineState,
    profile_id: &str,
    model_name: Option<&str>,
) -> Result<EngineConfig, String> {
    let store = state.load_profiles_checked();
    let settings = state.load_settings_checked();
    let port = if settings.ollama_port == 0 {
        DEFAULT_OLLAMA_PORT
    } else {
        settings.ollama_port
    };
    let canonical_id = if let Some(goal) = builtin_goal_for_id(profile_id) {
        builtin_id_for_goal(goal).to_owned()
    } else {
        profile_id.to_owned()
    };

    if let Some(goal) = builtin_goal_for_id(&canonical_id) {
        let hardware = collect_hardware_for_platform(state.platform.as_ref(), &state.paths, None);
        let suggested = speedia_core::heuristics::suggest_config(
            &hardware,
            None,
            goal,
            None,
            DEFAULT_HOST,
            port,
        );
        let mut cfg = suggested.config;
        cfg.model_path = model_name.unwrap_or_default().to_owned();
        cfg.host = DEFAULT_HOST.to_owned();
        cfg.port = port;
        return Ok(cfg);
    }

    let custom = store
        .custom_profiles
        .iter()
        .find(|p| p.id == canonical_id)
        .ok_or_else(|| format!("profile '{profile_id}' not found"))?;
    let mut cfg = custom.config_for_model(model_name.unwrap_or_default());
    cfg.host = DEFAULT_HOST.to_owned();
    cfg.port = port;
    Ok(cfg)
}

#[tauri::command]
pub(crate) async fn get_ollama_status(
    state: tauri::State<'_, AppEngineState>,
) -> Result<OllamaDiscoveryInfo, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let settings = temp_state.load_settings_checked();
        let mut info = build_ollama_discovery_info_for_state(&temp_state, &settings, true);
        let hw =
            collect_hardware_for_platform(temp_state.platform.as_ref(), &temp_state.paths, None);
        populate_ollama_size_estimates(&mut info, &hw);
        Ok(info)
    })
    .await
    .map_err(|err| format!("Ollama status check failed: {err}"))?
}

/// Persists a user-selected Ollama executable, activates Ollama mode, and notifies the web panel.
pub fn apply_ollama_binary_for_state(
    state: &AppEngineState,
    resolved: PathBuf,
) -> Result<EngineListResponse, String> {
    let settings = {
        let _guard = lock_unpoisoned(&state.settings_io_lock);
        let mut settings = state.load_settings_checked();
        settings.ollama_binary_path = Some(resolved);
        settings.active_engine_kind = EngineKind::Ollama;
        state.save_settings_checked(&settings)?;
        settings
    };
    state
        .web_panel
        .broadcast_engine_status(&state.manager.snapshot());
    Ok(build_engine_list_response(state, settings, true))
}

#[tauri::command]
pub(crate) async fn pick_ollama_binary(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
) -> Result<Option<EngineListResponse>, String> {
    let temp_state = state.inner().clone();
    let lang = *lock_unpoisoned(&state.ui_language);
    let filter_name = match lang {
        TrayLanguage::Es => "Ejecutable ollama",
        TrayLanguage::En => "ollama executable",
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
        validate_ipc_local_path(&path, "ollama_binary_path")?;
        let resolved = resolve_ollama_binary(&path).ok_or_else(|| {
            format!(
                "Selected file must be a local '{}' executable.",
                ollama_exe_name()
            )
        })?;
        apply_ollama_binary_for_state(&temp_state, resolved).map(Some)
    })
    .await
    .map_err(|err| format!("Selecting Ollama executable failed: {err}"))?
}

#[tauri::command]
pub(crate) async fn clear_ollama_binary(
    state: tauri::State<'_, AppEngineState>,
) -> Result<EngineListResponse, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let settings = {
            let _guard = lock_unpoisoned(&temp_state.settings_io_lock);
            let mut settings = temp_state.load_settings_checked();
            settings.ollama_binary_path = None;
            temp_state.save_settings_checked(&settings)?;
            settings
        };
        temp_state
            .web_panel
            .broadcast_engine_status(&temp_state.manager.snapshot());
        Ok(build_engine_list_response(&temp_state, settings, false))
    })
    .await
    .map_err(|err| format!("Clearing Ollama binary path failed: {err}"))?
}

#[tauri::command]
pub(crate) async fn preview_ollama_command(
    state: tauri::State<'_, AppEngineState>,
    config: EngineConfig,
    model_name: Option<String>,
    idle_timeout_secs: Option<u64>,
) -> Result<CommandPreviewResponse, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        preview_ollama_command_for_state(
            &temp_state,
            &config,
            model_name.as_deref(),
            idle_timeout_secs,
        )
    })
    .await
    .map_err(|err| format!("Ollama command preview task failed: {err}"))?
}

pub(crate) fn start_ollama_engine_blocking(
    state: &AppEngineState,
    config: EngineConfig,
    model_name: Option<String>,
    mut options: LifecycleOptions,
) -> Result<EngineRuntimeSnapshot, String> {
    let _coord = lock_unpoisoned(&state.engine_lifecycle_coord);
    ensure_tuner_not_running(&state.tuner)?;
    options.validate().map_err(|err| err.to_string())?;
    let trimmed_model = model_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if let Some(ref name) = trimmed_model {
        validate_ollama_model_name(name).map_err(|err| err.to_string())?;
    }
    let current_settings = state.load_settings_checked();
    let bin = discover_ollama_binary(current_settings.ollama_binary_path.as_deref()).ok_or_else(
        || match current_settings.ollama_binary_path.as_deref() {
            Some(configured) => format!(
                "The configured Ollama binary '{}' is missing or no longer valid. Select a valid '{}' executable or clear the custom path.",
                configured.display(),
                ollama_exe_name()
            ),
            None => format!(
                "Could not locate '{}' executable. Install Ollama or browse to its binary.",
                ollama_exe_name()
            ),
        },
    )?;
    // Validate loopback host, port, and env-var mapping before touching settings.
    build_ollama_env(
        &bin.to_string_lossy(),
        &config,
        trimmed_model.as_deref(),
        options.idle_timeout_secs,
    )
    .map_err(|err| err.to_string())?;

    let settings = {
        let _guard = lock_unpoisoned(&state.settings_io_lock);
        let mut settings = state.load_settings_checked();
        settings.active_engine_kind = EngineKind::Ollama;
        settings.ollama_port = config.port;
        settings.ollama_model = trimmed_model.clone();
        settings.idle_timeout_secs = options.idle_timeout_secs;
        settings.auto_restart = options.auto_restart.enabled;
        settings.max_restart_attempts = options.auto_restart.max_attempts;
        settings.switch_power_plan = options.system_tuning.switch_power_plan;
        settings.switch_power_plan_on_battery = options.system_tuning.switch_power_plan_on_battery;
        settings.process_priority = options.system_tuning.process_priority;
        settings.system_dry_run = options.system_tuning.dry_run || state.system_guard.is_dry_run();
        if let Err(err) = state.save_settings_checked(&settings) {
            tracing::warn!("Failed to persist Ollama settings before launch: {err}");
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
        process_priority: settings.process_priority,
        dry_run: options.system_tuning.dry_run || settings.system_dry_run,
    };
    options.allow_local_router_bridge = settings.allow_local_router_bridge;

    state
        .manager
        .start_ollama(&bin, config, trimmed_model, options)
        .map_err(|err| err.to_string())
}

#[tauri::command]
pub(crate) async fn start_ollama_engine(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
    config: EngineConfig,
    model_name: Option<String>,
    options: LifecycleOptions,
) -> Result<EngineRuntimeSnapshot, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _ = &app_handle;
        start_ollama_engine_blocking(&temp_state, config, model_name, options)
    })
    .await
    .map_err(|err| format!("Ollama start task failed: {err}"))?
}
