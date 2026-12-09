//! Tauri desktop application entry point and IPC commands for SpeedIA.

use std::path::{Path, PathBuf};

use serde::Serialize;
use speedia_core::gguf::{ModelInfo, read_model_info};
use speedia_core::hardware::HardwareFingerprint;
use speedia_core::planner::{KvCacheType, MemoryPlan, PlanRequest, plan_memory};
use speedia_core::{APP_NAME, APP_VERSION};
use speedia_engine::{discover_llama_binary, probe_engine_devices};
use speedia_platform::{current_platform, detect_hardware as platform_detect_hardware};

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

/// Launches the SpeedIA Tauri desktop runtime.
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .try_init();

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            get_app_info,
            detect_hardware,
            plan_model
        ])
        .run(tauri::generate_context!())
        .expect("error while running SpeedIA");
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
