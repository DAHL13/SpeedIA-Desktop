use std::path::PathBuf;

use serde::Serialize;
use speedia_core::engine_config::{
    CommandBuildResult, OmittedFlagWarning, SupportedFlags, format_command_line,
};
use speedia_core::gguf::ModelInfo;
use speedia_core::hardware::HardwareFingerprint;
use speedia_core::planner::MemoryPlan;
use speedia_core::profile::ResolvedProfile;
use speedia_core::{APP_NAME, APP_VERSION};
use speedia_engine::{DiscoveredEngine, EngineSettings, OllamaModelInfo, PartialCacheNotice};
use speedia_platform::current_platform;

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

/// Discovery and local-model status for the optional Ollama engine backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OllamaDiscoveryInfo {
    pub installed: bool,
    pub binary_path: Option<PathBuf>,
    pub version: Option<String>,
    pub models: Vec<OllamaModelInfo>,
    pub port: u16,
    pub selected_model: Option<String>,
    pub server_running: bool,
}

/// Discovered engines and persisted engine preferences returned to the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EngineListResponse {
    pub engines: Vec<DiscoveredEngine>,
    pub settings: EngineSettings,
    pub ollama: OllamaDiscoveryInfo,
}

/// Command preview payload pairing raw arguments with the canonical formatted command line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CommandPreviewResponse {
    pub args: Vec<String>,
    pub command_line: String,
    pub omitted_flags: Vec<OmittedFlagWarning>,
    #[serde(default)]
    pub env_vars: Vec<(String, String)>,
}

impl From<CommandBuildResult> for CommandPreviewResponse {
    fn from(built: CommandBuildResult) -> Self {
        let command_line = format_command_line(&built.args);
        Self {
            args: built.args,
            command_line,
            omitted_flags: built.omitted_flags,
            env_vars: Vec::new(),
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub partial_cache: Option<PartialCacheNotice>,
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

/// Response payload returned by `export_hw_profile_v1` for copying into SpeedIA Web.
#[derive(Debug, Clone, Serialize)]
pub struct HwProfileExportResponse {
    pub profile: speedia_core::hw_profile::HwProfileV1,
    pub json: String,
    pub saved_to_config: bool,
}

/// Status of the opt-in local bridge between SpeedIA Desktop and same-user SpeedIA Router.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LocalRouterBridgeStatus {
    pub enabled: bool,
    pub router_detected: bool,
    pub session_file_active: bool,
    pub desktop_portable: bool,
}

/// Response payload returned by `export_bench_report_v1`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BenchReportExportResponse {
    pub json: String,
    pub report: speedia_core::bench_report::BenchReportV1,
    pub suggested_filename: String,
    pub warnings: Vec<String>,
}

/// Preview payload returned by `import_bench_report_v1_dialog`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ImportedBenchReportPreview {
    pub report: speedia_core::bench_report::BenchReportV1,
    pub model_hash_matches: bool,
    pub hardware_hash_matches: bool,
    pub adjustments: Vec<String>,
}
