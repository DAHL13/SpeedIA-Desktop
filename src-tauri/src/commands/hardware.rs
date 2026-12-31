use std::path::{Path, PathBuf};

use speedia_core::gguf::read_model_info;
use speedia_core::hardware::HardwareFingerprint;
use speedia_core::planner::{
    KvCacheType, ModelSizeRecommendation, PlanRequest, plan_memory, recommend_model_size,
};
use speedia_engine::{
    SpeediaPaths, discover_llama_binary, discover_llama_binary_for_paths, probe_engine_devices,
    probe_engine_devices_for_paths, resolve_active_server_binary, save_hw_profile,
};
use speedia_platform::{Platform, current_platform, detect_hardware as platform_detect_hardware};
use tauri_plugin_dialog::DialogExt;

use crate::dto::{AppInfo, HwProfileExportResponse, PlanModelResponse, build_app_info};
use crate::state::{AppEngineState, lock_unpoisoned};
use crate::tray::TrayLanguage;
use crate::validation::validate_ipc_local_path;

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
    validate_ipc_local_path(model_path, "model_path")?;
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

pub(crate) fn collect_hardware_for_platform(
    platform: &dyn Platform,
    paths: &SpeediaPaths,
    binary_path: Option<&Path>,
) -> HardwareFingerprint {
    let bin = resolve_active_server_binary(paths, binary_path)
        .ok()
        .or_else(|| {
            discover_llama_binary_for_paths(paths, None)
                .map(speedia_engine::ApprovedEngineBinary::into_path_buf)
        });
    let engine_devices = bin.and_then(|p| probe_engine_devices_for_paths(paths, &p).ok());
    platform_detect_hardware(platform, engine_devices.as_deref())
}

#[tauri::command]
pub(crate) fn get_app_info() -> AppInfo {
    build_app_info()
}

#[tauri::command]
pub(crate) async fn detect_hardware(
    state: tauri::State<'_, AppEngineState>,
) -> Result<HardwareFingerprint, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let hw =
            collect_hardware_for_platform(temp_state.platform.as_ref(), &temp_state.paths, None);
        if let Err(err) = save_hw_profile(&temp_state.paths, &hw) {
            tracing::warn!("Could not persist hw_profile.json: {err}");
        }
        Ok(hw)
    })
    .await
    .map_err(|err| format!("Hardware detection task failed: {err}"))?
}

#[tauri::command]
pub(crate) async fn export_hw_profile_v1(
    state: tauri::State<'_, AppEngineState>,
) -> Result<HwProfileExportResponse, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let hw =
            collect_hardware_for_platform(temp_state.platform.as_ref(), &temp_state.paths, None);
        let profile = speedia_core::hw_profile::HwProfileV1::from_hardware(&hw)
            .map_err(|err| err.to_string())?;
        let json = profile.to_json_pretty().map_err(|err| err.to_string())?;
        let saved_to_config = match save_hw_profile(&temp_state.paths, &hw) {
            Ok(_) => true,
            Err(err) => {
                tracing::warn!("Could not persist hw_profile.json: {err}");
                false
            }
        };
        Ok(HwProfileExportResponse {
            profile,
            json,
            saved_to_config,
        })
    })
    .await
    .map_err(|err| format!("Hardware profile export task failed: {err}"))?
}

#[tauri::command]
pub(crate) async fn get_model_size_recommendation(
    state: tauri::State<'_, AppEngineState>,
) -> Result<ModelSizeRecommendation, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let hw =
            collect_hardware_for_platform(temp_state.platform.as_ref(), &temp_state.paths, None);
        Ok(recommend_model_size(&hw))
    })
    .await
    .map_err(|err| format!("Model size recommendation task failed: {err}"))?
}

#[tauri::command]
pub(crate) async fn plan_model(
    state: tauri::State<'_, AppEngineState>,
    model_path: String,
    target_ctx: Option<u32>,
    kv_cache_type: Option<KvCacheType>,
) -> Result<PlanModelResponse, String> {
    let temp_state = state.inner().clone();
    let path = PathBuf::from(model_path);
    tauri::async_runtime::spawn_blocking(move || {
        validate_ipc_local_path(&path, "model_path")?;
        let model = read_model_info(&path).map_err(|err| err.to_string())?;
        let hardware =
            collect_hardware_for_platform(temp_state.platform.as_ref(), &temp_state.paths, None);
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
    })
    .await
    .map_err(|err| format!("Memory planning task failed: {err}"))?
}

#[tauri::command]
pub(crate) async fn pick_model_file(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
) -> Result<Option<String>, String> {
    let lang = *lock_unpoisoned(&state.ui_language);
    let filter_name = match lang {
        TrayLanguage::Es => "Modelos GGUF",
        TrayLanguage::En => "GGUF Models",
    };
    tauri::async_runtime::spawn_blocking(move || {
        let Some(selected) = app_handle
            .dialog()
            .file()
            .add_filter(filter_name, &["gguf"])
            .blocking_pick_file()
        else {
            return Ok(None);
        };
        let path = selected
            .into_path()
            .map_err(|err| format!("Unsupported file path returned by dialog: {err}"))?;
        validate_ipc_local_path(&path, "model_path")?;
        Ok(Some(path.display().to_string()))
    })
    .await
    .map_err(|err| format!("Model picker task failed: {err}"))?
}
