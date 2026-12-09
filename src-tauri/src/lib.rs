//! Tauri desktop application entry point and IPC commands for SpeedIA.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Serialize;
use speedia_core::engine_config::{CommandBuildResult, EngineConfig, build_command};
use speedia_core::gguf::{ModelInfo, read_model_info};
use speedia_core::hardware::HardwareFingerprint;
use speedia_core::planner::{KvCacheType, MemoryPlan, PlanRequest, plan_memory};
use speedia_core::{APP_NAME, APP_VERSION};
use speedia_engine::{
    DiscoveredEngine, EngineManager, EngineProbeResult, EngineRuntimeSnapshot, EngineSettings,
    InstalledEngineEntry, LifecycleOptions, LogSnapshot, ReleaseAssetOption, ReleaseCatalog,
    SpeediaPaths, TargetArch, TargetOs, accept_installed_engine, discover_engines,
    discover_llama_binary, download_and_install_asset, fetch_llama_release_catalog, load_settings,
    probe_engine_devices, resolve_active_server_binary, resolve_server_binary, save_settings,
};
use speedia_platform::{current_platform, detect_hardware as platform_detect_hardware};
use tauri::{Emitter, Manager};

/// Shared engine lifecycle state managed by Tauri.
pub struct AppEngineState {
    pub paths: SpeediaPaths,
    pub manager: Arc<EngineManager>,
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
) -> Result<CommandBuildResult, String> {
    let resolved = match binary_path {
        Some(p) => resolve_server_binary(p),
        None => resolve_active_server_binary(&state.paths, None).ok(),
    };

    if let Some(bin) = resolved {
        state
            .manager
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
) -> Result<CommandBuildResult, String> {
    let paths = state.paths.clone();
    let manager = Arc::clone(&state.manager);
    tauri::async_runtime::spawn_blocking(move || {
        let local_state = AppEngineState { paths, manager };
        let explicit = binary_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        preview_command_for_state(&local_state, explicit.as_deref(), &config)
    })
    .await
    .map_err(|err| format!("Command preview task failed: {err}"))?
}

#[tauri::command]
async fn start_engine(
    state: tauri::State<'_, AppEngineState>,
    binary_path: Option<String>,
    config: EngineConfig,
    options: LifecycleOptions,
) -> Result<EngineRuntimeSnapshot, String> {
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

        let mut settings = load_settings(&paths).unwrap_or_default();
        settings.host = config.host.clone();
        settings.port = config.port;
        settings.idle_timeout_secs = options.idle_timeout_secs;
        settings.auto_restart = options.auto_restart.enabled;
        settings.max_restart_attempts = options.auto_restart.max_attempts;
        let _ = save_settings(&paths, &settings);

        manager
            .start(&bin, config, options)
            .map_err(|err| err.to_string())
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

/// Launches the SpeedIA Tauri desktop runtime.
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .try_init();

    let paths = SpeediaPaths::resolve();
    let manager = Arc::new(EngineManager::new(paths.clone()));
    let state = AppEngineState { paths, manager };

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(state)
        .setup(|app| {
            let state = app.state::<AppEngineState>();

            let status_handle = app.handle().clone();
            state.manager.set_status_listener(Arc::new(move |snapshot| {
                let _ = status_handle.emit("engine://status", snapshot);
            }));

            let log_handle = app.handle().clone();
            state.manager.set_log_listener(Arc::new(move |entry| {
                let _ = log_handle.emit("engine://log", entry);
            }));

            Ok(())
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
            clear_engine_logs
        ])
        .build(tauri::generate_context!())
        .expect("error while building SpeedIA");

    app.run(|app_handle, event| {
        if let tauri::RunEvent::Exit = event {
            let state = app_handle.state::<AppEngineState>();
            let _ = state.manager.stop();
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
        let state = AppEngineState {
            paths: paths.clone(),
            manager: Arc::new(EngineManager::new(paths)),
        };

        assert_eq!(state.manager.snapshot().status, EngineStatus::Stopped);

        let cfg = EngineConfig::new("models/tiny.gguf");
        let preview = preview_command_for_state(&state, None, &cfg).expect("preview command");
        assert!(preview.args.iter().any(|a| a == "models/tiny.gguf"));
        assert!(preview.args.iter().any(|a| a == "127.0.0.1"));

        let _ = std::fs::remove_dir_all(&root);
    }
}
