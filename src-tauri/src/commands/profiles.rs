use std::path::{Path, PathBuf};

use speedia_core::OptimizationGoal;
use speedia_core::catalog::ParamCatalog;
use speedia_core::engine_config::EngineConfig;
use speedia_core::gguf::read_model_info;
use speedia_core::planner::{PlanRequest, plan_memory};
use speedia_core::profile::{
    PROFILE_SCHEMA_V1, Profile, ResolvedProfile, builtin_goal_for_id, builtin_id_for_goal,
};
use speedia_core::restore::now_unix_ms;
use speedia_engine::{
    BuiltinProfileResolutionRequest, EngineKind, EngineRuntimeSnapshot, EngineSettings,
    EngineStatus, LifecycleOptions, resolve_active_server_binary,
    resolve_builtin_profiles_with_cache,
};
use tauri::Emitter;
use tauri_plugin_dialog::DialogExt;

use crate::commands::engine::{
    ensure_tuner_not_running, lifecycle_options_from_settings, start_engine_blocking_coordinated,
};
use crate::commands::hardware::collect_hardware_for_platform;
use crate::commands::ollama::resolve_profile_ollama_config;
use crate::dto::{ProfileCatalogResponse, ProfileChangedEvent};
use crate::state::{AppEngineState, lock_unpoisoned};
use crate::tray::TrayLanguage;
use crate::tray_actions::{resolve_lightweight_priority_override, sync_tray_from_state};
use crate::validation::{
    has_json_extension, safe_export_file_name, validate_ipc_local_path, validate_ipc_profile_id,
    validate_optional_model_path, validate_profile_export_path,
};

/// Builds the combined built-in + custom profile catalog for an optional model and binary path.
pub fn build_profile_catalog_for_state(
    state: &AppEngineState,
    model_path: Option<&Path>,
    binary_path: Option<&Path>,
) -> Result<ProfileCatalogResponse, String> {
    let store = state.load_profiles_checked();
    let settings = state.load_settings_checked();

    let model = match model_path {
        Some(p) if !p.as_os_str().is_empty() => {
            Some(read_model_info(p).map_err(|err| err.to_string())?)
        }
        _ => None,
    };

    let resolved_bin = resolve_active_server_binary(&state.paths, binary_path).ok();
    let probed = resolved_bin
        .as_deref()
        .and_then(|bin| state.manager.probe_cached(bin).ok());
    let supported_flags = probed.as_ref().map(|p| p.supported_flags.clone());
    let cache_identity = state
        .resolve_bench_cache_identity(resolved_bin.as_deref().or(binary_path), probed.as_ref());

    let hardware = collect_hardware_for_platform(
        state.platform.as_ref(),
        &state.paths,
        resolved_bin.as_deref(),
    );

    let builtin_resolution =
        resolve_builtin_profiles_with_cache(&BuiltinProfileResolutionRequest {
            paths: &state.paths,
            hardware: &hardware,
            model: model.as_ref(),
            supported_flags: supported_flags.as_ref(),
            cache_identity: &cache_identity,
            host: &settings.host,
            port: settings.port,
            allow_kv_quality_loss: false,
            bench_io_lock: Some(&state.bench_io_lock),
        });
    if let Some(msg) = builtin_resolution.cache_warning {
        tracing::warn!("{msg}");
        state.record_quarantine_notice(msg);
    }
    let partial_cache = builtin_resolution.partial_cache;
    let mut profiles = builtin_resolution.profiles;

    for custom in &store.custom_profiles {
        let plan = model.as_ref().map(|m| {
            plan_memory(
                &hardware,
                m,
                &PlanRequest {
                    target_ctx: custom.config.ctx_size,
                    kv_cache_type: custom.config.cache_type_k.unwrap_or_default(),
                    goal: Some(custom.goal),
                },
            )
        });
        profiles.push(ResolvedProfile {
            profile: custom.clone(),
            plan,
            notes: Vec::new(),
        });
    }

    Ok(ProfileCatalogResponse {
        active_profile_id: store.resolve_active_profile_id(),
        profiles,
        hardware,
        model,
        supported_flags,
        partial_cache,
    })
}

pub(crate) fn resolve_profile_launch_config(
    state: &AppEngineState,
    profile_id: &str,
    model_path: &Path,
    binary_path: &Path,
) -> Result<EngineConfig, String> {
    let store = state.load_profiles_checked();
    let settings = state.load_settings_checked();
    let canonical_id = if let Some(goal) = builtin_goal_for_id(profile_id) {
        builtin_id_for_goal(goal).to_owned()
    } else {
        profile_id.to_owned()
    };

    if let Some(goal) = builtin_goal_for_id(&canonical_id) {
        let model = read_model_info(model_path).map_err(|err| err.to_string())?;
        let probed = state.manager.probe_cached(binary_path).ok();
        let supported = probed.as_ref().map(|p| p.supported_flags.clone());
        let cache_identity = state.resolve_bench_cache_identity(Some(binary_path), probed.as_ref());
        let hardware =
            collect_hardware_for_platform(state.platform.as_ref(), &state.paths, Some(binary_path));
        let builtin_resolution =
            resolve_builtin_profiles_with_cache(&BuiltinProfileResolutionRequest {
                paths: &state.paths,
                hardware: &hardware,
                model: Some(&model),
                supported_flags: supported.as_ref(),
                cache_identity: &cache_identity,
                host: &settings.host,
                port: settings.port,
                allow_kv_quality_loss: false,
                bench_io_lock: Some(&state.bench_io_lock),
            });
        if let Some(msg) = builtin_resolution.cache_warning {
            tracing::warn!("{msg}");
            state.record_quarantine_notice(msg);
        }
        let found = builtin_resolution
            .profiles
            .into_iter()
            .find(|r| r.profile.goal == goal)
            .ok_or_else(|| "built-in profile could not be resolved".to_owned())?;
        return Ok(found
            .profile
            .config_for_model(&model_path.to_string_lossy()));
    }

    let custom = store
        .custom_profiles
        .iter()
        .find(|p| p.id == canonical_id)
        .ok_or_else(|| format!("profile '{profile_id}' not found"))?;
    Ok(custom.config_for_model(&model_path.to_string_lossy()))
}

#[tauri::command]
pub(crate) fn get_param_catalog() -> ParamCatalog {
    ParamCatalog::default_catalog().clone()
}

#[tauri::command]
pub(crate) async fn list_profiles(
    state: tauri::State<'_, AppEngineState>,
    model_path: Option<String>,
) -> Result<ProfileCatalogResponse, String> {
    let temp_state = state.inner().clone();

    tauri::async_runtime::spawn_blocking(move || {
        let model_buf = validate_optional_model_path(model_path.as_deref())?;
        build_profile_catalog_for_state(&temp_state, model_buf.as_deref(), None)
    })
    .await
    .map_err(|err| format!("Failed to list profiles: {err}"))?
}

#[tauri::command]
pub(crate) async fn set_active_profile(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
    profile_id: String,
    apply_to_running: Option<bool>,
) -> Result<ProfileCatalogResponse, String> {
    let temp_state = state.inner().clone();

    tauri::async_runtime::spawn_blocking(move || {
        validate_ipc_profile_id(&profile_id)?;
        let (store, canonical) = {
            let _guard = lock_unpoisoned(&temp_state.profiles_io_lock);
            let mut store = temp_state.load_profiles_checked();
            let canonical = if let Some(goal) = builtin_goal_for_id(&profile_id) {
                builtin_id_for_goal(goal).to_owned()
            } else if store.custom_profiles.iter().any(|p| p.id == profile_id) {
                profile_id
            } else {
                return Err(format!("Profile '{profile_id}' was not found."));
            };

            store.active_profile_id = canonical.clone();
            temp_state.save_profiles_checked(&store)?;
            (store, canonical)
        };
        sync_tray_from_state(&temp_state, &store);

        let mut restarted = false;
        let snap = temp_state.manager.snapshot();
        let is_active = matches!(
            snap.status,
            EngineStatus::Starting | EngineStatus::Running { .. } | EngineStatus::Unhealthy { .. }
        );
        if apply_to_running.unwrap_or(false) && is_active {
            let _coord = lock_unpoisoned(&temp_state.engine_lifecycle_coord);
            ensure_tuner_not_running(&temp_state.tuner)?;
            let settings = temp_state.load_settings_synchronized();
            let options = lifecycle_options_from_settings(&settings, &temp_state.system_guard);
            if snap.engine_kind == EngineKind::Ollama {
                if let Some(bin) = snap.binary_path.as_deref() {
                    let model_name = snap
                        .active_model
                        .as_deref()
                        .map(|p| p.to_string_lossy().into_owned())
                        .filter(|s| !s.is_empty());
                    let cfg = resolve_profile_ollama_config(
                        &temp_state,
                        &canonical,
                        model_name.as_deref(),
                    )?;
                    temp_state
                        .manager
                        .start_ollama(bin, cfg, model_name, options)
                        .map_err(|err| err.to_string())?;
                    restarted = true;
                }
            } else if let (Some(bin), Some(model)) =
                (snap.binary_path.as_deref(), snap.active_model.as_deref())
            {
                let cfg = resolve_profile_launch_config(&temp_state, &canonical, model, bin)?;
                let mut opts = options;
                if let Some(prio) =
                    resolve_lightweight_priority_override(&temp_state, &canonical, model, bin)
                {
                    opts.system_tuning.process_priority = prio;
                }
                temp_state
                    .manager
                    .start(bin, cfg, opts)
                    .map_err(|err| err.to_string())?;
                restarted = true;
            }
        }

        temp_state
            .web_panel
            .broadcast_profile_changed(&canonical, restarted);
        let _ = app_handle.emit(
            "profiles://active-changed",
            ProfileChangedEvent {
                active_profile_id: canonical,
                restarted,
            },
        );
        let active_model = if snap.engine_kind == EngineKind::Ollama {
            None
        } else {
            snap.active_model.as_deref()
        };
        let active_bin = if snap.engine_kind == EngineKind::Ollama {
            None
        } else {
            snap.binary_path.as_deref()
        };
        build_profile_catalog_for_state(&temp_state, active_model, active_bin)
    })
    .await
    .map_err(|err| format!("Failed to set active profile: {err}"))?
}

#[tauri::command]
pub(crate) async fn save_custom_profile(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
    id: Option<String>,
    name: String,
    goal: OptimizationGoal,
    description: Option<String>,
    config: EngineConfig,
) -> Result<ProfileCatalogResponse, String> {
    let temp_state = state.inner().clone();

    tauri::async_runtime::spawn_blocking(move || {
        let (store, saved_id) = {
            let _guard = lock_unpoisoned(&temp_state.profiles_io_lock);
            let mut store = temp_state.load_profiles_checked();
            let profile = Profile {
                schema: PROFILE_SCHEMA_V1.to_owned(),
                id: id.unwrap_or_default(),
                name,
                goal,
                builtin: false,
                description,
                config,
                bench_result: None,
                updated_at_unix_ms: now_unix_ms(),
            };
            let saved_id = store
                .upsert_custom(profile)
                .map_err(|err| err.to_string())?;
            store.active_profile_id = saved_id.clone();
            temp_state.save_profiles_checked(&store)?;
            (store, saved_id)
        };
        sync_tray_from_state(&temp_state, &store);
        temp_state
            .web_panel
            .broadcast_profile_changed(&saved_id, false);
        let _ = app_handle.emit(
            "profiles://active-changed",
            ProfileChangedEvent {
                active_profile_id: saved_id,
                restarted: false,
            },
        );
        build_profile_catalog_for_state(&temp_state, None, None)
    })
    .await
    .map_err(|err| format!("Failed to save custom profile: {err}"))?
}

#[tauri::command]
pub(crate) async fn delete_custom_profile(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
    profile_id: String,
) -> Result<ProfileCatalogResponse, String> {
    let temp_state = state.inner().clone();

    tauri::async_runtime::spawn_blocking(move || {
        validate_ipc_profile_id(&profile_id)?;
        let store = {
            let _guard = lock_unpoisoned(&temp_state.profiles_io_lock);
            let mut store = temp_state.load_profiles_checked();
            store
                .delete_custom(&profile_id)
                .map_err(|err| err.to_string())?;
            temp_state.save_profiles_checked(&store)?;
            store
        };
        sync_tray_from_state(&temp_state, &store);
        let active_id = store.resolve_active_profile_id();
        temp_state
            .web_panel
            .broadcast_profile_changed(&active_id, false);
        let _ = app_handle.emit(
            "profiles://active-changed",
            ProfileChangedEvent {
                active_profile_id: active_id,
                restarted: false,
            },
        );
        build_profile_catalog_for_state(&temp_state, None, None)
    })
    .await
    .map_err(|err| format!("Failed to delete custom profile: {err}"))?
}

#[tauri::command]
pub(crate) async fn export_profile_json(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
    profile_id: String,
    model_path: Option<String>,
) -> Result<Option<String>, String> {
    let temp_state = state.inner().clone();

    tauri::async_runtime::spawn_blocking(move || {
        validate_ipc_profile_id(&profile_id)?;
        let model_buf = validate_optional_model_path(model_path.as_deref())?;
        let catalog_res = build_profile_catalog_for_state(&temp_state, model_buf.as_deref(), None)?;
        let resolved = catalog_res
            .profiles
            .into_iter()
            .find(|r| r.profile.id == profile_id)
            .ok_or_else(|| format!("Profile '{profile_id}' was not found."))?;
        let default_name = safe_export_file_name(&resolved.profile.id);
        let filter_name = match *lock_unpoisoned(&temp_state.ui_language) {
            TrayLanguage::Es => "Perfil JSON de SpeedIA",
            TrayLanguage::En => "SpeedIA Profile JSON",
        };
        let Some(selected) = app_handle
            .dialog()
            .file()
            .set_file_name(&default_name)
            .add_filter(filter_name, &["json"])
            .blocking_save_file()
        else {
            return Ok(None);
        };
        let dest = selected
            .into_path()
            .map_err(|err| format!("Unsupported file path returned by dialog: {err}"))?;
        validate_profile_export_path(&temp_state.paths, &dest)?;
        resolved
            .profile
            .export_to_path(&dest)
            .map_err(|err| err.to_string())?;
        Ok(Some(dest.display().to_string()))
    })
    .await
    .map_err(|err| format!("Failed to export profile: {err}"))?
}

#[tauri::command]
pub(crate) async fn import_profile_json(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
) -> Result<Option<ProfileCatalogResponse>, String> {
    let temp_state = state.inner().clone();

    tauri::async_runtime::spawn_blocking(move || {
        let filter_name = match *lock_unpoisoned(&temp_state.ui_language) {
            TrayLanguage::Es => "Perfil JSON de SpeedIA",
            TrayLanguage::En => "SpeedIA Profile JSON",
        };
        let Some(selected) = app_handle
            .dialog()
            .file()
            .add_filter(filter_name, &["json"])
            .blocking_pick_file()
        else {
            return Ok(None);
        };
        let source_path = selected
            .into_path()
            .map_err(|err| format!("Unsupported file path returned by dialog: {err}"))?;
        validate_ipc_local_path(&source_path, "profile import path")?;
        if !has_json_extension(&source_path) {
            return Err("Profile import file must have a .json extension.".to_owned());
        }
        let imported = Profile::import_from_path(&source_path).map_err(|err| err.to_string())?;
        let (store, assigned_id) = {
            let _guard = lock_unpoisoned(&temp_state.profiles_io_lock);
            let mut store = temp_state.load_profiles_checked();
            let assigned_id = store
                .import_profile(imported)
                .map_err(|err| err.to_string())?;
            store.active_profile_id = assigned_id.clone();
            temp_state.save_profiles_checked(&store)?;
            (store, assigned_id)
        };
        sync_tray_from_state(&temp_state, &store);
        temp_state
            .web_panel
            .broadcast_profile_changed(&assigned_id, false);
        let _ = app_handle.emit(
            "profiles://active-changed",
            ProfileChangedEvent {
                active_profile_id: assigned_id,
                restarted: false,
            },
        );
        build_profile_catalog_for_state(&temp_state, None, None).map(Some)
    })
    .await
    .map_err(|err| format!("Failed to import profile: {err}"))?
}

/// Error returned by [`launch_with_profile_for_web_panel`] distinguishing invalid IDs, policy conflicts, and launch errors.
pub(crate) enum WebPanelLaunchError {
    BadRequest(&'static str),
    Policy(&'static str),
    Launch(String),
}

/// Core profile-launch helper shared by desktop IPC and the local web panel (`POST /api/engine/start`).
pub(crate) fn launch_with_profile_for_state(
    state: &AppEngineState,
    profile_id: &str,
    model_path: &Path,
    config_override: Option<EngineConfig>,
    options: LifecycleOptions,
) -> Result<EngineRuntimeSnapshot, String> {
    launch_with_profile_inner(
        state,
        profile_id,
        model_path,
        config_override,
        options,
        None::<fn(&AppEngineState, &EngineSettings) -> Result<(), WebPanelLaunchError>>,
    )
    .map_err(|err| match err {
        WebPanelLaunchError::BadRequest(msg) | WebPanelLaunchError::Policy(msg) => msg.to_owned(),
        WebPanelLaunchError::Launch(msg) => msg,
    })
}

/// Launches a profile from the local web panel while validating policy checks both before
/// reading model/binary files and atomically under `engine_lifecycle_coord` BEFORE mutating
/// persisted settings/profiles or touching any running engine.
pub(crate) fn launch_with_profile_for_web_panel<F>(
    state: &AppEngineState,
    profile_id: &str,
    model_path: &Path,
    options: LifecycleOptions,
    policy_check: F,
) -> Result<EngineRuntimeSnapshot, WebPanelLaunchError>
where
    F: Fn(&AppEngineState, &EngineSettings) -> Result<(), WebPanelLaunchError>,
{
    launch_with_profile_inner(
        state,
        profile_id,
        model_path,
        None,
        options,
        Some(policy_check),
    )
}

pub(crate) fn launch_with_profile_inner<F>(
    state: &AppEngineState,
    profile_id: &str,
    model_path: &Path,
    config_override: Option<EngineConfig>,
    options: LifecycleOptions,
    policy_check: Option<F>,
) -> Result<EngineRuntimeSnapshot, WebPanelLaunchError>
where
    F: Fn(&AppEngineState, &EngineSettings) -> Result<(), WebPanelLaunchError>,
{
    validate_ipc_profile_id(profile_id).map_err(WebPanelLaunchError::Launch)?;
    if model_path.as_os_str().is_empty() {
        return Err(WebPanelLaunchError::Launch(
            "Please select a .gguf model file before launching.".to_owned(),
        ));
    }
    validate_ipc_local_path(model_path, "model_path").map_err(WebPanelLaunchError::Launch)?;

    // Pre-validate policy, folder containment, and profile existence BEFORE probing binaries
    // or reading GGUF headers from disk (while keeping atomic revalidation under lifecycle lock).
    if let Some(ref check) = policy_check {
        let current_settings = state.load_settings_synchronized();
        check(state, &current_settings)?;
    }

    let bin = resolve_active_server_binary(&state.paths, None)
        .map_err(|e| WebPanelLaunchError::Launch(e.to_string()))?;

    // Read-only preparation (GGUF metadata, engine probe, benchmark cache lookup) happens OUTSIDE
    // `engine_lifecycle_coord` so policy revalidation runs immediately before mutating state or spawning.
    let canonical = if let Some(goal) = builtin_goal_for_id(profile_id) {
        builtin_id_for_goal(goal).to_owned()
    } else {
        profile_id.to_owned()
    };

    let has_override = config_override.is_some();
    let config = match config_override {
        Some(mut cfg) => {
            cfg.model_path = model_path.to_string_lossy().into_owned();
            cfg
        }
        None => resolve_profile_launch_config(state, &canonical, model_path, &bin)
            .map_err(WebPanelLaunchError::Launch)?,
    };

    let priority_override = if has_override {
        None
    } else {
        resolve_lightweight_priority_override(state, &canonical, model_path, &bin)
    };

    let coord_guard = lock_unpoisoned(&state.engine_lifecycle_coord);
    ensure_tuner_not_running(&state.tuner).map_err(WebPanelLaunchError::Launch)?;
    if let Some(check) = policy_check {
        let current_settings = {
            let _sg = lock_unpoisoned(&state.settings_io_lock);
            state.load_settings_checked()
        };
        check(state, &current_settings)?;
    }

    let store = {
        let _guard = lock_unpoisoned(&state.profiles_io_lock);
        let mut store = state.load_profiles_checked();
        store.active_profile_id = canonical.clone();
        if let Err(err) = state.save_profiles_checked(&store) {
            tracing::warn!("Failed to persist active profile before launch: {err}");
        }
        store
    };

    let snap = start_engine_blocking_coordinated(state, config, options, priority_override)
        .map_err(WebPanelLaunchError::Launch)?;
    drop(coord_guard);

    sync_tray_from_state(state, &store);
    state.web_panel.broadcast_profile_changed(&canonical, false);
    if let Some(handle) = lock_unpoisoned(&state.app_handle).as_ref() {
        let _ = handle.emit(
            "profiles://active-changed",
            ProfileChangedEvent {
                active_profile_id: canonical,
                restarted: false,
            },
        );
    }
    Ok(snap)
}

#[tauri::command]
pub(crate) async fn launch_with_profile(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
    profile_id: String,
    model_path: String,
    config_override: Option<EngineConfig>,
    options: LifecycleOptions,
) -> Result<EngineRuntimeSnapshot, String> {
    let temp_state = state.inner().clone();
    let _ = &app_handle;

    tauri::async_runtime::spawn_blocking(move || {
        let model = PathBuf::from(model_path.trim());
        launch_with_profile_for_state(&temp_state, &profile_id, &model, config_override, options)
    })
    .await
    .map_err(|err| format!("Failed to launch with profile: {err}"))?
}
