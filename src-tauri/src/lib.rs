//! Tauri desktop application entry point and IPC commands for SpeedIA.

pub mod tray;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use speedia_core::catalog::ParamCatalog;
use speedia_core::engine_config::{
    CommandBuildResult, EngineConfig, OmittedFlagWarning, SupportedFlags, build_command,
    format_command_line,
};
use speedia_core::gguf::{ModelInfo, read_model_info};
use speedia_core::hardware::HardwareFingerprint;
use speedia_core::planner::{KvCacheType, MemoryPlan, PlanRequest, plan_memory};
use speedia_core::profile::{
    PROFILE_SCHEMA_V1, Profile, ProfileStore, ResolvedProfile, builtin_goal_for_id,
    builtin_id_for_goal, resolve_builtin_profiles,
};
use speedia_core::restore::{ProcessPriority, SystemTuningOptions, now_unix_ms};
use speedia_core::{APP_NAME, APP_VERSION, OptimizationGoal};
use speedia_engine::{
    AutoRestartConfig, DiscoveredEngine, EngineManager, EngineProbeResult, EngineRuntimeSnapshot,
    EngineSettings, EngineStatus, InstalledEngineEntry, LifecycleOptions, LogSnapshot,
    ReleaseAssetOption, ReleaseCatalog, SpeediaPaths, TargetArch, TargetOs,
    accept_installed_engine, discover_engines, discover_llama_binary, download_and_install_asset,
    fetch_llama_release_catalog, load_settings, probe_engine_devices, resolve_active_server_binary,
    resolve_server_binary, save_settings,
};
use speedia_platform::{
    Platform, RecoveryReport, SystemGuard, SystemSafetySnapshot, current_platform,
    detect_hardware as platform_detect_hardware,
};
use tauri::{Emitter, Manager};

use crate::tray::{TrayController, TrayLanguage, TrayProfileEntry};

/// Shared engine lifecycle and system-safety state managed by Tauri.
pub struct AppEngineState {
    pub paths: SpeediaPaths,
    pub platform: Arc<dyn Platform>,
    pub system_guard: Arc<SystemGuard>,
    pub manager: Arc<EngineManager>,
    pub exiting: Arc<AtomicBool>,
    pub tray: Arc<Mutex<Option<TrayController>>>,
}

impl AppEngineState {
    /// Creates an [`AppEngineState`] with a custom [`Platform`] (used for startup and tests).
    pub fn with_platform(paths: SpeediaPaths, platform: Arc<dyn Platform>) -> Self {
        let settings = load_settings(&paths).unwrap_or_default();
        let system_guard = Arc::new(SystemGuard::new(
            paths.restore_journal_path(),
            Arc::clone(&platform),
            settings.system_dry_run,
        ));
        system_guard.set_preferences(
            settings.switch_power_plan,
            settings.process_priority,
            settings.system_dry_run,
        );
        let manager = Arc::new(EngineManager::with_system_guard(
            paths.clone(),
            Arc::clone(&system_guard),
        ));
        Self {
            paths,
            platform,
            system_guard,
            manager,
            exiting: Arc::new(AtomicBool::new(false)),
            tray: Arc::new(Mutex::new(None)),
        }
    }
}

/// Basic runtime metadata returned to the frontend UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AppInfo {
    pub name: String,
    pub version: String,
    pub platform: String,
    pub platform_supported: bool,
}

/// Combined hardware, model metadata, and memory plan returned to the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlanModelResponse {
    pub hardware: HardwareFingerprint,
    pub model: ModelInfo,
    pub plan: MemoryPlan,
}

/// Discovered engines and persisted engine preferences returned to the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EngineListResponse {
    pub engines: Vec<DiscoveredEngine>,
    pub settings: EngineSettings,
}

/// Command preview payload pairing raw arguments with the canonical formatted command line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CommandPreviewResponse {
    pub args: Vec<String>,
    pub command_line: String,
    pub omitted_flags: Vec<OmittedFlagWarning>,
}

impl From<CommandBuildResult> for CommandPreviewResponse {
    fn from(built: CommandBuildResult) -> Self {
        let command_line = format_command_line(&built.args);
        Self {
            args: built.args,
            command_line,
            omitted_flags: built.omitted_flags,
        }
    }
}

/// Resolved built-in + custom profiles paired with host hardware and probed engine flags.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProfileCatalogResponse {
    pub active_profile_id: String,
    pub profiles: Vec<ResolvedProfile>,
    pub hardware: HardwareFingerprint,
    pub model: Option<ModelInfo>,
    pub supported_flags: Option<SupportedFlags>,
}

/// Event emitted when the active profile changes (from UI or system tray).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProfileChangedEvent {
    pub active_profile_id: String,
    pub restarted: bool,
}

/// Builds the current [`AppInfo`] snapshot from core constants and platform state.
pub fn build_app_info() -> AppInfo {
    let platform = current_platform();
    AppInfo {
        name: APP_NAME.to_owned(),
        version: APP_VERSION.to_owned(),
        platform: platform.name().to_owned(),
        platform_supported: platform.is_supported(),
    }
}

/// Detects host hardware and optionally enriches GPU data from a discovered `llama.cpp` binary.
pub fn collect_hardware_fingerprint() -> HardwareFingerprint {
    let platform = current_platform();
    let engine_devices =
        discover_llama_binary(None).and_then(|bin| probe_engine_devices(&bin).ok());
    platform_detect_hardware(platform.as_ref(), engine_devices.as_deref())
}

/// Parses a GGUF file and computes its memory fit plan against the current host hardware.
pub fn plan_model_for_path(
    model_path: &Path,
    target_ctx: Option<u32>,
    kv_cache_type: Option<KvCacheType>,
) -> Result<PlanModelResponse, String> {
    let model = read_model_info(model_path).map_err(|err| err.to_string())?;
    let hardware = collect_hardware_fingerprint();
    let request = PlanRequest {
        target_ctx,
        kv_cache_type: kv_cache_type.unwrap_or_default(),
        goal: None,
    };
    let plan = plan_memory(&hardware, &model, &request);
    Ok(PlanModelResponse {
        hardware,
        model,
        plan,
    })
}

/// Previews the exact `llama-server` command for `config`, using probed flags if a binary exists.
pub fn preview_command_for_state(
    state: &AppEngineState,
    binary_path: Option<&Path>,
    config: &EngineConfig,
) -> Result<CommandPreviewResponse, String> {
    preview_command_with_manager(&state.paths, &state.manager, binary_path, config)
        .map(CommandPreviewResponse::from)
}

fn preview_command_with_manager(
    paths: &SpeediaPaths,
    manager: &EngineManager,
    binary_path: Option<&Path>,
    config: &EngineConfig,
) -> Result<CommandBuildResult, String> {
    let resolved = match binary_path {
        Some(p) => resolve_server_binary(p),
        None => resolve_active_server_binary(paths, None).ok(),
    };

    if let Some(bin) = resolved {
        manager
            .preview_command(&bin, config)
            .map_err(|err| err.to_string())
    } else {
        let fallback_bin = if cfg!(target_os = "windows") {
            "llama-server.exe"
        } else {
            "llama-server"
        };
        build_command(fallback_bin, config, None).map_err(|err| err.to_string())
    }
}

fn collect_hardware_for_platform(
    platform: &dyn Platform,
    paths: &SpeediaPaths,
    binary_path: Option<&Path>,
) -> HardwareFingerprint {
    let bin = binary_path
        .and_then(resolve_server_binary)
        .or_else(|| resolve_active_server_binary(paths, None).ok())
        .or_else(|| discover_llama_binary(None));
    let engine_devices = bin.and_then(|p| probe_engine_devices(&p).ok());
    platform_detect_hardware(platform, engine_devices.as_deref())
}

fn tray_entries_from_store(store: &ProfileStore) -> Vec<TrayProfileEntry> {
    let mut entries = vec![
        TrayProfileEntry {
            id: speedia_core::profile::BUILTIN_PROFILE_FAST_ID.to_owned(),
            name: "Fast".to_owned(),
            builtin: true,
        },
        TrayProfileEntry {
            id: speedia_core::profile::BUILTIN_PROFILE_LONG_CONTEXT_ID.to_owned(),
            name: "Long Context".to_owned(),
            builtin: true,
        },
        TrayProfileEntry {
            id: speedia_core::profile::BUILTIN_PROFILE_LIGHTWEIGHT_ID.to_owned(),
            name: "Lightweight".to_owned(),
            builtin: true,
        },
    ];
    for custom in &store.custom_profiles {
        entries.push(TrayProfileEntry {
            id: custom.id.clone(),
            name: custom.name.clone(),
            builtin: false,
        });
    }
    entries
}

fn sync_tray_from_state(state: &AppEngineState, store: &ProfileStore) {
    if state.exiting.load(Ordering::SeqCst) {
        return;
    }
    let tray_opt = state.tray.lock().ok().and_then(|g| g.as_ref().cloned());
    if let Some(tray) = tray_opt {
        let status = state.manager.snapshot().status;
        let active_id = store.resolve_active_profile_id();
        let entries = tray_entries_from_store(store);
        tauri::async_runtime::spawn_blocking(move || {
            tray.sync_state(&status, Some(&active_id), Some(&entries));
        });
    }
}

/// Builds the combined built-in + custom profile catalog for an optional model and binary path.
pub fn build_profile_catalog_for_state(
    state: &AppEngineState,
    model_path: Option<&Path>,
    binary_path: Option<&Path>,
) -> Result<ProfileCatalogResponse, String> {
    let store = ProfileStore::load_from_path(&state.paths.profiles_path())
        .map_err(|err| err.to_string())?;
    let settings = load_settings(&state.paths).unwrap_or_default();

    let model = match model_path {
        Some(p) if !p.as_os_str().is_empty() => {
            Some(read_model_info(p).map_err(|err| err.to_string())?)
        }
        _ => None,
    };

    let resolved_bin = match binary_path {
        Some(p) => resolve_server_binary(p),
        None => resolve_active_server_binary(&state.paths, None).ok(),
    };
    let supported_flags = resolved_bin
        .as_deref()
        .and_then(|bin| state.manager.probe_cached(bin).ok())
        .map(|probe| probe.supported_flags);

    let hardware = collect_hardware_for_platform(
        state.platform.as_ref(),
        &state.paths,
        resolved_bin.as_deref(),
    );

    let mut profiles = resolve_builtin_profiles(
        &hardware,
        model.as_ref(),
        supported_flags.as_ref(),
        &settings.host,
        settings.port,
    );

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
    })
}

fn resolve_profile_launch_config(
    state: &AppEngineState,
    profile_id: &str,
    model_path: &Path,
    binary_path: &Path,
) -> Result<EngineConfig, String> {
    let store = ProfileStore::load_from_path(&state.paths.profiles_path())
        .map_err(|err| err.to_string())?;
    let settings = load_settings(&state.paths).unwrap_or_default();
    let canonical_id = if let Some(goal) = builtin_goal_for_id(profile_id) {
        builtin_id_for_goal(goal).to_owned()
    } else {
        profile_id.to_owned()
    };

    if let Some(goal) = builtin_goal_for_id(&canonical_id) {
        let model = read_model_info(model_path).map_err(|err| err.to_string())?;
        let supported = state
            .manager
            .probe_cached(binary_path)
            .ok()
            .map(|p| p.supported_flags);
        let hardware =
            collect_hardware_for_platform(state.platform.as_ref(), &state.paths, Some(binary_path));
        let resolved = resolve_builtin_profiles(
            &hardware,
            Some(&model),
            supported.as_ref(),
            &settings.host,
            settings.port,
        );
        let found = resolved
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

fn lifecycle_options_from_settings(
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
            process_priority: settings.process_priority,
            dry_run: settings.system_dry_run || guard.is_dry_run(),
        },
    }
}

/// Switches the active profile from the system tray menu, restarting an active engine if running.
pub fn switch_profile_from_tray(app_handle: &tauri::AppHandle<tauri::Wry>, profile_id: &str) {
    let state = app_handle.state::<AppEngineState>();
    let Ok(mut store) = ProfileStore::load_from_path(&state.paths.profiles_path()) else {
        return;
    };
    let canonical = if let Some(goal) = builtin_goal_for_id(profile_id) {
        builtin_id_for_goal(goal).to_owned()
    } else if store.custom_profiles.iter().any(|p| p.id == profile_id) {
        profile_id.to_owned()
    } else {
        return;
    };
    store.active_profile_id = canonical.clone();
    if store.save_to_path(&state.paths.profiles_path()).is_err() {
        return;
    }

    let snap = state.manager.snapshot();
    let is_active = matches!(
        snap.status,
        EngineStatus::Starting | EngineStatus::Running { .. } | EngineStatus::Unhealthy { .. }
    );
    let mut restarted = false;
    if is_active
        && let (Some(bin), Some(model)) =
            (snap.binary_path.as_deref(), snap.active_model.as_deref())
        && let Ok(cfg) = resolve_profile_launch_config(&state, &canonical, model, bin)
    {
        let settings = load_settings(&state.paths).unwrap_or_default();
        let options = lifecycle_options_from_settings(&settings, &state.system_guard);
        if state.manager.start(bin, cfg, options).is_ok() {
            restarted = true;
        }
    }

    let tray_opt = state.tray.lock().ok().and_then(|g| g.as_ref().cloned());
    if let Some(tray) = tray_opt {
        let entries = tray_entries_from_store(&store);
        tray.sync_state(
            &state.manager.snapshot().status,
            Some(&canonical),
            Some(&entries),
        );
    }

    let _ = app_handle.emit(
        "profiles://active-changed",
        ProfileChangedEvent {
            active_profile_id: canonical,
            restarted,
        },
    );
}

/// Launches the engine from the system tray using the last used model and active profile.
pub fn launch_active_profile_from_tray(app_handle: &tauri::AppHandle<tauri::Wry>) -> bool {
    let state = app_handle.state::<AppEngineState>();
    let settings = load_settings(&state.paths).unwrap_or_default();
    let Some(model_path) = settings.last_model_path.as_ref().filter(|p| p.is_file()) else {
        return false;
    };
    let Ok(bin) = resolve_active_server_binary(&state.paths, None) else {
        return false;
    };
    let store = ProfileStore::load_from_path(&state.paths.profiles_path()).unwrap_or_default();
    let active_id = store.resolve_active_profile_id();
    let Ok(cfg) = resolve_profile_launch_config(&state, &active_id, model_path, &bin) else {
        return false;
    };
    let options = lifecycle_options_from_settings(&settings, &state.system_guard);
    state.manager.start(&bin, cfg, options).is_ok()
}

#[tauri::command]
fn get_app_info() -> AppInfo {
    build_app_info()
}

#[tauri::command]
async fn detect_hardware() -> Result<HardwareFingerprint, String> {
    tauri::async_runtime::spawn_blocking(collect_hardware_fingerprint)
        .await
        .map_err(|err| format!("Hardware detection task failed: {err}"))
}

#[tauri::command]
async fn plan_model(
    model_path: String,
    target_ctx: Option<u32>,
    kv_cache_type: Option<KvCacheType>,
) -> Result<PlanModelResponse, String> {
    let path = PathBuf::from(model_path);
    tauri::async_runtime::spawn_blocking(move || {
        plan_model_for_path(&path, target_ctx, kv_cache_type)
    })
    .await
    .map_err(|err| format!("Memory planning task failed: {err}"))?
}

#[tauri::command]
async fn list_engines(
    state: tauri::State<'_, AppEngineState>,
) -> Result<EngineListResponse, String> {
    let paths = state.paths.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let settings = load_settings(&paths).unwrap_or_default();
        let engines = discover_engines(&paths, &settings);
        Ok(EngineListResponse { engines, settings })
    })
    .await
    .map_err(|err| format!("Engine listing task failed: {err}"))?
}

#[tauri::command]
async fn set_custom_engine_path(
    state: tauri::State<'_, AppEngineState>,
    path: Option<String>,
    selected_id: Option<String>,
) -> Result<EngineListResponse, String> {
    let paths = state.paths.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut settings = load_settings(&paths).unwrap_or_default();
        if let Some(custom) = path {
            let trimmed = custom.trim();
            settings.custom_binary_path = if trimmed.is_empty() {
                None
            } else {
                Some(PathBuf::from(trimmed))
            };
        }
        if selected_id.is_some() {
            settings.selected_engine_id = selected_id.filter(|s| !s.trim().is_empty());
        }
        save_settings(&paths, &settings).map_err(|err| err.to_string())?;
        let engines = discover_engines(&paths, &settings);
        Ok(EngineListResponse { engines, settings })
    })
    .await
    .map_err(|err| format!("Saving engine settings failed: {err}"))?
}

#[tauri::command]
async fn fetch_llama_releases() -> Result<ReleaseCatalog, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let os = TargetOs::current().map_err(|err| err.to_string())?;
        let arch = TargetArch::current().map_err(|err| err.to_string())?;
        fetch_llama_release_catalog(os, arch).map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| format!("Release query task failed: {err}"))?
}

#[tauri::command]
async fn download_llama_release(
    state: tauri::State<'_, AppEngineState>,
    option: ReleaseAssetOption,
    accepted_by_user: bool,
) -> Result<InstalledEngineEntry, String> {
    let paths = state.paths.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let entry = download_and_install_asset(&paths, &option, accepted_by_user)
            .map_err(|err| err.to_string())?;
        let mut settings = load_settings(&paths).unwrap_or_default();
        settings.selected_engine_id = Some(entry.id.clone());
        let _ = save_settings(&paths, &settings);
        Ok(entry)
    })
    .await
    .map_err(|err| format!("Download task failed: {err}"))?
}

#[tauri::command]
async fn accept_managed_engine(
    state: tauri::State<'_, AppEngineState>,
    id: String,
) -> Result<InstalledEngineEntry, String> {
    let paths = state.paths.clone();
    tauri::async_runtime::spawn_blocking(move || {
        accept_installed_engine(&paths, &id).map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| format!("Accept task failed: {err}"))?
}

#[tauri::command]
async fn probe_engine(
    state: tauri::State<'_, AppEngineState>,
    binary_path: Option<String>,
) -> Result<EngineProbeResult, String> {
    let paths = state.paths.clone();
    let manager = Arc::clone(&state.manager);
    tauri::async_runtime::spawn_blocking(move || {
        let explicit = binary_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let bin =
            resolve_active_server_binary(&paths, explicit.as_deref()).map_err(|e| e.to_string())?;
        manager.probe_cached(&bin).map_err(|e| e.to_string())
    })
    .await
    .map_err(|err| format!("Engine probe task failed: {err}"))?
}

#[tauri::command]
async fn preview_engine_command(
    state: tauri::State<'_, AppEngineState>,
    binary_path: Option<String>,
    config: EngineConfig,
) -> Result<CommandPreviewResponse, String> {
    let paths = state.paths.clone();
    let manager = Arc::clone(&state.manager);
    tauri::async_runtime::spawn_blocking(move || {
        let explicit = binary_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        preview_command_with_manager(&paths, &manager, explicit.as_deref(), &config)
            .map(CommandPreviewResponse::from)
    })
    .await
    .map_err(|err| format!("Command preview task failed: {err}"))?
}

fn start_engine_blocking(
    paths: &SpeediaPaths,
    manager: &EngineManager,
    guard: &SystemGuard,
    binary_path: Option<&str>,
    config: EngineConfig,
    mut options: LifecycleOptions,
) -> Result<EngineRuntimeSnapshot, String> {
    let explicit = binary_path
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let bin =
        resolve_active_server_binary(paths, explicit.as_deref()).map_err(|e| e.to_string())?;

    let mut settings = load_settings(paths).unwrap_or_default();
    settings.host = config.host.clone();
    settings.port = config.port;
    settings.idle_timeout_secs = options.idle_timeout_secs;
    settings.auto_restart = options.auto_restart.enabled;
    settings.max_restart_attempts = options.auto_restart.max_attempts;
    settings.switch_power_plan = options.system_tuning.switch_power_plan;
    settings.process_priority = options.system_tuning.process_priority;
    settings.system_dry_run = options.system_tuning.dry_run || guard.is_dry_run();
    if !config.model_path.trim().is_empty() {
        settings.last_model_path = Some(PathBuf::from(&config.model_path));
    }
    let _ = save_settings(paths, &settings);

    guard.set_preferences(
        settings.switch_power_plan,
        settings.process_priority,
        settings.system_dry_run,
    );
    options.system_tuning = SystemTuningOptions {
        switch_power_plan: settings.switch_power_plan,
        process_priority: settings.process_priority,
        dry_run: options.system_tuning.dry_run || settings.system_dry_run,
    };

    manager
        .start(&bin, config, options)
        .map_err(|err| err.to_string())
}

#[tauri::command]
async fn start_engine(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
    binary_path: Option<String>,
    config: EngineConfig,
    options: LifecycleOptions,
) -> Result<EngineRuntimeSnapshot, String> {
    let paths = state.paths.clone();
    let manager = Arc::clone(&state.manager);
    let guard = Arc::clone(&state.system_guard);
    tauri::async_runtime::spawn_blocking(move || {
        let snap = start_engine_blocking(
            &paths,
            &manager,
            &guard,
            binary_path.as_deref(),
            config,
            options,
        )?;
        let _ = app_handle.emit("system://safety-updated", guard.snapshot());
        Ok(snap)
    })
    .await
    .map_err(|err| format!("Engine start task failed: {err}"))?
}

#[tauri::command]
async fn stop_engine(
    state: tauri::State<'_, AppEngineState>,
) -> Result<EngineRuntimeSnapshot, String> {
    let manager = Arc::clone(&state.manager);
    tauri::async_runtime::spawn_blocking(move || manager.stop().map_err(|err| err.to_string()))
        .await
        .map_err(|err| format!("Engine stop task failed: {err}"))?
}

#[tauri::command]
async fn restart_engine(
    state: tauri::State<'_, AppEngineState>,
) -> Result<EngineRuntimeSnapshot, String> {
    let manager = Arc::clone(&state.manager);
    tauri::async_runtime::spawn_blocking(move || manager.restart().map_err(|err| err.to_string()))
        .await
        .map_err(|err| format!("Engine restart task failed: {err}"))?
}

#[tauri::command]
fn get_engine_status(state: tauri::State<'_, AppEngineState>) -> EngineRuntimeSnapshot {
    state.manager.snapshot()
}

#[tauri::command]
fn get_engine_logs(
    state: tauri::State<'_, AppEngineState>,
    since_seq: Option<u64>,
    limit: Option<usize>,
) -> LogSnapshot {
    state.manager.logs_since(since_seq, limit.unwrap_or(500))
}

#[tauri::command]
fn clear_engine_logs(state: tauri::State<'_, AppEngineState>) {
    state.manager.clear_log_buffer();
}

#[tauri::command]
async fn get_system_safety_status(
    state: tauri::State<'_, AppEngineState>,
) -> Result<SystemSafetySnapshot, String> {
    let guard = Arc::clone(&state.system_guard);
    tauri::async_runtime::spawn_blocking(move || guard.snapshot())
        .await
        .map_err(|err| format!("System safety query failed: {err}"))
}

#[tauri::command]
async fn update_system_safety_settings(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
    switch_power_plan: bool,
    process_priority: ProcessPriority,
    dry_run: bool,
) -> Result<SystemSafetySnapshot, String> {
    let paths = state.paths.clone();
    let guard = Arc::clone(&state.system_guard);
    tauri::async_runtime::spawn_blocking(move || {
        let mut settings = load_settings(&paths).unwrap_or_default();
        settings.switch_power_plan = switch_power_plan;
        settings.process_priority = process_priority;
        settings.system_dry_run = dry_run;
        save_settings(&paths, &settings).map_err(|err| err.to_string())?;
        guard.set_preferences(switch_power_plan, process_priority, dry_run);
        let snap = guard.snapshot();
        let _ = app_handle.emit("system://safety-updated", &snap);
        Ok(snap)
    })
    .await
    .map_err(|err| format!("Failed to update safety settings: {err}"))?
}

#[tauri::command]
async fn run_startup_recovery(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
) -> Result<RecoveryReport, String> {
    let guard = Arc::clone(&state.system_guard);
    tauri::async_runtime::spawn_blocking(move || {
        let report = guard.recover_on_startup();
        let _ = app_handle.emit("system://safety-updated", guard.snapshot());
        report
    })
    .await
    .map_err(|err| format!("Startup recovery task failed: {err}"))
}

#[tauri::command]
fn dismiss_recovery_notice(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
) -> SystemSafetySnapshot {
    state.system_guard.dismiss_recovery_notice();
    let snap = state.system_guard.snapshot();
    let _ = app_handle.emit("system://safety-updated", &snap);
    snap
}

#[tauri::command]
fn clear_dry_run_log(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
) -> SystemSafetySnapshot {
    state.system_guard.clear_dry_run_log();
    let snap = state.system_guard.snapshot();
    let _ = app_handle.emit("system://safety-updated", &snap);
    snap
}

#[tauri::command]
fn set_ui_language(state: tauri::State<'_, AppEngineState>, lang: String) {
    let parsed = TrayLanguage::from_code(&lang);
    let status = state.manager.snapshot().status;
    let store = ProfileStore::load_from_path(&state.paths.profiles_path()).unwrap_or_default();
    let active_id = store.resolve_active_profile_id();
    let entries = tray_entries_from_store(&store);
    if let Ok(guard) = state.tray.lock()
        && let Some(tray) = guard.as_ref()
    {
        tray.set_language(parsed, status, Some(active_id), Some(entries));
    }
}

#[tauri::command]
fn get_param_catalog() -> ParamCatalog {
    ParamCatalog::default_catalog().clone()
}

#[tauri::command]
async fn list_profiles(
    state: tauri::State<'_, AppEngineState>,
    model_path: Option<String>,
    binary_path: Option<String>,
) -> Result<ProfileCatalogResponse, String> {
    let paths = state.paths.clone();
    let platform = Arc::clone(&state.platform);
    let manager = Arc::clone(&state.manager);
    let guard = Arc::clone(&state.system_guard);
    let exiting = Arc::clone(&state.exiting);
    let tray = Arc::clone(&state.tray);

    tauri::async_runtime::spawn_blocking(move || {
        let temp_state = AppEngineState {
            paths,
            platform,
            system_guard: guard,
            manager,
            exiting,
            tray,
        };
        let model_buf = model_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let bin_buf = binary_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        build_profile_catalog_for_state(&temp_state, model_buf.as_deref(), bin_buf.as_deref())
    })
    .await
    .map_err(|err| format!("Failed to list profiles: {err}"))?
}

#[tauri::command]
async fn set_active_profile(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
    profile_id: String,
    apply_to_running: Option<bool>,
) -> Result<ProfileCatalogResponse, String> {
    let paths = state.paths.clone();
    let platform = Arc::clone(&state.platform);
    let manager = Arc::clone(&state.manager);
    let guard = Arc::clone(&state.system_guard);
    let exiting = Arc::clone(&state.exiting);
    let tray = Arc::clone(&state.tray);

    tauri::async_runtime::spawn_blocking(move || {
        let temp_state = AppEngineState {
            paths,
            platform,
            system_guard: guard,
            manager,
            exiting,
            tray,
        };
        let mut store = ProfileStore::load_from_path(&temp_state.paths.profiles_path())
            .map_err(|err| err.to_string())?;
        let canonical = if let Some(goal) = builtin_goal_for_id(&profile_id) {
            builtin_id_for_goal(goal).to_owned()
        } else if store.custom_profiles.iter().any(|p| p.id == profile_id) {
            profile_id
        } else {
            return Err(format!("Profile '{profile_id}' was not found."));
        };

        store.active_profile_id = canonical.clone();
        store
            .save_to_path(&temp_state.paths.profiles_path())
            .map_err(|err| err.to_string())?;
        sync_tray_from_state(&temp_state, &store);

        let mut restarted = false;
        let snap = temp_state.manager.snapshot();
        let is_active = matches!(
            snap.status,
            EngineStatus::Starting | EngineStatus::Running { .. } | EngineStatus::Unhealthy { .. }
        );
        if apply_to_running.unwrap_or(false)
            && is_active
            && let (Some(bin), Some(model)) =
                (snap.binary_path.as_deref(), snap.active_model.as_deref())
        {
            let cfg = resolve_profile_launch_config(&temp_state, &canonical, model, bin)?;
            let settings = load_settings(&temp_state.paths).unwrap_or_default();
            let options = lifecycle_options_from_settings(&settings, &temp_state.system_guard);
            temp_state
                .manager
                .start(bin, cfg, options)
                .map_err(|err| err.to_string())?;
            restarted = true;
        }

        let _ = app_handle.emit(
            "profiles://active-changed",
            ProfileChangedEvent {
                active_profile_id: canonical,
                restarted,
            },
        );
        let active_model = snap.active_model.as_deref();
        let active_bin = snap.binary_path.as_deref();
        build_profile_catalog_for_state(&temp_state, active_model, active_bin)
    })
    .await
    .map_err(|err| format!("Failed to set active profile: {err}"))?
}

#[tauri::command]
async fn save_custom_profile(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
    id: Option<String>,
    name: String,
    goal: OptimizationGoal,
    description: Option<String>,
    config: EngineConfig,
) -> Result<ProfileCatalogResponse, String> {
    let paths = state.paths.clone();
    let platform = Arc::clone(&state.platform);
    let manager = Arc::clone(&state.manager);
    let guard = Arc::clone(&state.system_guard);
    let exiting = Arc::clone(&state.exiting);
    let tray = Arc::clone(&state.tray);

    tauri::async_runtime::spawn_blocking(move || {
        let temp_state = AppEngineState {
            paths,
            platform,
            system_guard: guard,
            manager,
            exiting,
            tray,
        };
        let mut store = ProfileStore::load_from_path(&temp_state.paths.profiles_path())
            .map_err(|err| err.to_string())?;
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
        store
            .save_to_path(&temp_state.paths.profiles_path())
            .map_err(|err| err.to_string())?;
        sync_tray_from_state(&temp_state, &store);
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
async fn delete_custom_profile(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
    profile_id: String,
) -> Result<ProfileCatalogResponse, String> {
    let paths = state.paths.clone();
    let platform = Arc::clone(&state.platform);
    let manager = Arc::clone(&state.manager);
    let guard = Arc::clone(&state.system_guard);
    let exiting = Arc::clone(&state.exiting);
    let tray = Arc::clone(&state.tray);

    tauri::async_runtime::spawn_blocking(move || {
        let temp_state = AppEngineState {
            paths,
            platform,
            system_guard: guard,
            manager,
            exiting,
            tray,
        };
        let mut store = ProfileStore::load_from_path(&temp_state.paths.profiles_path())
            .map_err(|err| err.to_string())?;
        store
            .delete_custom(&profile_id)
            .map_err(|err| err.to_string())?;
        store
            .save_to_path(&temp_state.paths.profiles_path())
            .map_err(|err| err.to_string())?;
        sync_tray_from_state(&temp_state, &store);
        let _ = app_handle.emit(
            "profiles://active-changed",
            ProfileChangedEvent {
                active_profile_id: store.resolve_active_profile_id(),
                restarted: false,
            },
        );
        build_profile_catalog_for_state(&temp_state, None, None)
    })
    .await
    .map_err(|err| format!("Failed to delete custom profile: {err}"))?
}

#[tauri::command]
async fn export_profile_json(
    state: tauri::State<'_, AppEngineState>,
    profile_id: String,
    destination_path: String,
    model_path: Option<String>,
    binary_path: Option<String>,
) -> Result<String, String> {
    let paths = state.paths.clone();
    let platform = Arc::clone(&state.platform);
    let manager = Arc::clone(&state.manager);
    let guard = Arc::clone(&state.system_guard);
    let exiting = Arc::clone(&state.exiting);
    let tray = Arc::clone(&state.tray);

    tauri::async_runtime::spawn_blocking(move || {
        let temp_state = AppEngineState {
            paths,
            platform,
            system_guard: guard,
            manager,
            exiting,
            tray,
        };
        let model_buf = model_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let bin_buf = binary_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let catalog_res =
            build_profile_catalog_for_state(&temp_state, model_buf.as_deref(), bin_buf.as_deref())?;
        let resolved = catalog_res
            .profiles
            .into_iter()
            .find(|r| r.profile.id == profile_id)
            .ok_or_else(|| format!("Profile '{profile_id}' was not found."))?;
        let dest = PathBuf::from(destination_path);
        resolved
            .profile
            .export_to_path(&dest)
            .map_err(|err| err.to_string())?;
        Ok(dest.display().to_string())
    })
    .await
    .map_err(|err| format!("Failed to export profile: {err}"))?
}

#[tauri::command]
async fn import_profile_json(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
    source_path: String,
) -> Result<ProfileCatalogResponse, String> {
    let paths = state.paths.clone();
    let platform = Arc::clone(&state.platform);
    let manager = Arc::clone(&state.manager);
    let guard = Arc::clone(&state.system_guard);
    let exiting = Arc::clone(&state.exiting);
    let tray = Arc::clone(&state.tray);

    tauri::async_runtime::spawn_blocking(move || {
        let temp_state = AppEngineState {
            paths,
            platform,
            system_guard: guard,
            manager,
            exiting,
            tray,
        };
        let imported =
            Profile::import_from_path(Path::new(&source_path)).map_err(|err| err.to_string())?;
        let mut store = ProfileStore::load_from_path(&temp_state.paths.profiles_path())
            .map_err(|err| err.to_string())?;
        let assigned_id = store
            .import_profile(imported)
            .map_err(|err| err.to_string())?;
        store.active_profile_id = assigned_id.clone();
        store
            .save_to_path(&temp_state.paths.profiles_path())
            .map_err(|err| err.to_string())?;
        sync_tray_from_state(&temp_state, &store);
        let _ = app_handle.emit(
            "profiles://active-changed",
            ProfileChangedEvent {
                active_profile_id: assigned_id,
                restarted: false,
            },
        );
        build_profile_catalog_for_state(&temp_state, None, None)
    })
    .await
    .map_err(|err| format!("Failed to import profile: {err}"))?
}

#[tauri::command]
async fn launch_with_profile(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
    profile_id: String,
    model_path: String,
    binary_path: Option<String>,
    config_override: Option<EngineConfig>,
    options: LifecycleOptions,
) -> Result<EngineRuntimeSnapshot, String> {
    let paths = state.paths.clone();
    let platform = Arc::clone(&state.platform);
    let manager = Arc::clone(&state.manager);
    let guard = Arc::clone(&state.system_guard);
    let exiting = Arc::clone(&state.exiting);
    let tray = Arc::clone(&state.tray);

    tauri::async_runtime::spawn_blocking(move || {
        let temp_state = AppEngineState {
            paths,
            platform,
            system_guard: guard,
            manager,
            exiting,
            tray,
        };
        let explicit_bin = binary_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let bin = resolve_active_server_binary(&temp_state.paths, explicit_bin.as_deref())
            .map_err(|e| e.to_string())?;
        let model = PathBuf::from(model_path.trim());
        if model.as_os_str().is_empty() {
            return Err("Please select a .gguf model file before launching.".to_owned());
        }

        let mut store = ProfileStore::load_from_path(&temp_state.paths.profiles_path())
            .map_err(|err| err.to_string())?;
        let canonical = if let Some(goal) = builtin_goal_for_id(&profile_id) {
            builtin_id_for_goal(goal).to_owned()
        } else {
            profile_id.clone()
        };
        store.active_profile_id = canonical.clone();
        let _ = store.save_to_path(&temp_state.paths.profiles_path());

        let config = match config_override {
            Some(mut cfg) => {
                cfg.model_path = model.to_string_lossy().into_owned();
                cfg
            }
            None => resolve_profile_launch_config(&temp_state, &canonical, &model, &bin)?,
        };

        let bin_str = bin.to_string_lossy().into_owned();
        let snap = start_engine_blocking(
            &temp_state.paths,
            &temp_state.manager,
            &temp_state.system_guard,
            Some(&bin_str),
            config,
            options,
        )?;

        sync_tray_from_state(&temp_state, &store);
        let _ = app_handle.emit(
            "system://safety-updated",
            temp_state.system_guard.snapshot(),
        );
        let _ = app_handle.emit(
            "profiles://active-changed",
            ProfileChangedEvent {
                active_profile_id: canonical,
                restarted: false,
            },
        );
        Ok(snap)
    })
    .await
    .map_err(|err| format!("Failed to launch with profile: {err}"))?
}

/// Launches the SpeedIA Tauri desktop runtime.
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .try_init();

    let paths = SpeediaPaths::resolve();
    let platform: Arc<dyn Platform> = Arc::from(current_platform());
    let state = AppEngineState::with_platform(paths, platform);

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

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(state)
        .setup(|app| {
            let state = app.state::<AppEngineState>();

            if state.platform.supports_tray() {
                let initial_store =
                    ProfileStore::load_from_path(&state.paths.profiles_path()).unwrap_or_default();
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
            let exiting_for_status = Arc::clone(&state.exiting);
            let tray_for_status = Arc::clone(&state.tray);

            state.manager.set_status_listener(Arc::new(move |snapshot| {
                if exiting_for_status.load(Ordering::SeqCst) {
                    return;
                }
                let _ = status_handle.emit("engine://status", snapshot);
                let _ = status_handle.emit("system://safety-updated", guard_for_status.snapshot());

                let tray_clone = tray_for_status
                    .lock()
                    .ok()
                    .and_then(|g| g.as_ref().cloned());
                if let Some(tray) = tray_clone {
                    let mgr = Arc::clone(&manager_for_status);
                    let exiting = Arc::clone(&exiting_for_status);
                    tauri::async_runtime::spawn_blocking(move || {
                        if !exiting.load(Ordering::SeqCst) {
                            tray.sync(&mgr.snapshot().status);
                        }
                    });
                }
            }));

            let log_handle = app.handle().clone();
            state.manager.set_log_listener(Arc::new(move |entry| {
                let _ = log_handle.emit("engine://log", entry);
            }));

            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event
                && window.label() == "main"
            {
                let state = window.state::<AppEngineState>();
                let status = state.manager.snapshot().status;
                let is_active = matches!(
                    status,
                    EngineStatus::Starting
                        | EngineStatus::Running { .. }
                        | EngineStatus::Unhealthy { .. }
                );
                if state.platform.supports_tray()
                    && !state.exiting.load(Ordering::SeqCst)
                    && is_active
                {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_app_info,
            detect_hardware,
            plan_model,
            list_engines,
            set_custom_engine_path,
            fetch_llama_releases,
            download_llama_release,
            accept_managed_engine,
            probe_engine,
            preview_engine_command,
            start_engine,
            stop_engine,
            restart_engine,
            get_engine_status,
            get_engine_logs,
            clear_engine_logs,
            get_system_safety_status,
            update_system_safety_settings,
            run_startup_recovery,
            dismiss_recovery_notice,
            clear_dry_run_log,
            set_ui_language,
            get_param_catalog,
            list_profiles,
            set_active_profile,
            save_custom_profile,
            delete_custom_profile,
            export_profile_json,
            import_profile_json,
            launch_with_profile
        ])
        .build(tauri::generate_context!())
        .expect("error while building SpeedIA");

    app.run(|app_handle, event| {
        if let tauri::RunEvent::Exit = event {
            let state = app_handle.state::<AppEngineState>();
            state.exiting.store(true, Ordering::SeqCst);
            let _ = state.manager.stop();
            let _ = state.system_guard.restore_all();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use speedia_engine::EngineStatus;

    #[test]
    fn app_info_matches_core_and_platform() {
        let info = build_app_info();
        assert_eq!(info.name, "SpeedIA");
        assert!(!info.version.is_empty());
        assert!(!info.platform.is_empty());
    }

    #[test]
    fn collect_hardware_and_plan_fixture_succeeds() {
        let hw = collect_hardware_fingerprint();
        hw.validate().expect("valid hardware schema");

        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("tests")
            .join("fixtures")
            .join("small_3b_q4_k_m.gguf");
        let resp = plan_model_for_path(&fixture, Some(4096), Some(KvCacheType::F16))
            .expect("plan fixture");
        assert_eq!(resp.model.metadata.architecture, "llama");
        assert_eq!(resp.plan.target_ctx, 4096);
    }

    #[test]
    fn plan_missing_model_returns_friendly_error() {
        let missing = PathBuf::from("nonexistent_model_file_12345.gguf");
        assert!(plan_model_for_path(&missing, None, None).is_err());
    }

    #[test]
    fn engine_state_previews_command_and_reports_stopped_by_default() {
        let root = std::env::temp_dir().join(format!("speedia_tauri_test_{}", std::process::id()));
        let paths = SpeediaPaths::from_base_dir(&root);
        let state = AppEngineState::with_platform(
            paths,
            Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
        );

        assert_eq!(state.manager.snapshot().status, EngineStatus::Stopped);

        let cfg = EngineConfig::new("models/tiny.gguf");
        let preview = preview_command_for_state(&state, None, &cfg).expect("preview command");
        assert!(preview.args.iter().any(|a| a == "models/tiny.gguf"));
        assert!(preview.args.iter().any(|a| a == "127.0.0.1"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn app_state_recovers_orphaned_power_plan_on_startup() {
        let root =
            std::env::temp_dir().join(format!("speedia_tauri_recovery_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        paths.ensure_dirs().expect("ensure dirs");

        let platform = Arc::new(speedia_platform::MockPlatform::windows_with_high_performance());
        platform.add_running_pid(54321, ProcessPriority::Normal);

        let prior_state = AppEngineState::with_platform(paths.clone(), platform.clone());
        prior_state
            .system_guard
            .apply_for_engine(54321, &SystemTuningOptions::default());
        assert_eq!(
            platform.active_plan().map(|p| p.id).as_deref(),
            Some("8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c")
        );
        // Snapshot the active journal before Drop runs, then simulate a process crash where Drop did not execute.
        let crashed_journal =
            std::fs::read_to_string(paths.restore_journal_path()).expect("read active journal");
        drop(prior_state);
        platform.remove_running_pid(54321);
        platform.set_active_plan_direct("8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c");
        std::fs::write(paths.restore_journal_path(), crashed_journal)
            .expect("restore crashed journal");

        let reopened_state = AppEngineState::with_platform(paths.clone(), platform.clone());
        let report = reopened_state.system_guard.recover_on_startup();
        assert!(report.found_pending_entries);
        assert!(report.recovered);
        assert_eq!(
            platform.active_plan().map(|p| p.id).as_deref(),
            Some("381b4222-f694-41f0-9685-ff5bb260df2e")
        );
        assert!(!paths.restore_journal_path().exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn param_catalog_and_profile_lifecycle_round_trip() {
        let root = std::env::temp_dir().join(format!(
            "speedia_tauri_profiles_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        let state = AppEngineState::with_platform(
            paths.clone(),
            Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
        );

        let catalog = ParamCatalog::default_catalog();
        assert_eq!(catalog.advanced_parameters().len(), 15);

        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("tests")
            .join("fixtures")
            .join("small_3b_q4_k_m.gguf");

        let catalog_res = build_profile_catalog_for_state(&state, Some(&fixture), None)
            .expect("build profile catalog");
        assert_eq!(
            catalog_res.active_profile_id,
            speedia_core::profile::BUILTIN_PROFILE_FAST_ID
        );
        assert_eq!(catalog_res.profiles.len(), 3);

        let fast_cfg = catalog_res.profiles[0]
            .profile
            .config_for_model(&fixture.to_string_lossy());
        let preview = preview_command_for_state(&state, None, &fast_cfg).expect("preview");
        assert_eq!(preview.command_line, format_command_line(&preview.args));

        let export_path = root.join("exported_fast.json");
        catalog_res.profiles[0]
            .profile
            .export_to_path(&export_path)
            .expect("export profile");

        let imported = Profile::import_from_path(&export_path).expect("import profile");
        assert_eq!(imported.config.model_path, "");

        let mut store = ProfileStore::load_from_path(&paths.profiles_path()).expect("load store");
        let custom_id = store.import_profile(imported).expect("store import");
        store.save_to_path(&paths.profiles_path()).expect("save");

        let updated_res = build_profile_catalog_for_state(&state, Some(&fixture), None)
            .expect("reload profile catalog");
        assert_eq!(updated_res.profiles.len(), 4);
        assert!(
            updated_res
                .profiles
                .iter()
                .any(|p| p.profile.id == custom_id)
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
