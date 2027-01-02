import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

import type {
  AppInfo,
  BenchReportExportResponse,
  CommandPreviewResponse,
  EngineListResponse,
  EngineProbeResult,
  EngineRuntimeSnapshot,
  HardwareFingerprint,
  HwProfileExportResponse,
  ImportedBenchReportPreview,
  InstalledEngineEntry,
  LocalRouterBridgeStatus,
  LogSnapshot,
  ModelScanResult,
  ModelSizeRecommendation,
  OllamaDiscoveryInfo,
  ParamCatalog,
  PlanModelResponse,
  ProfileCatalogResponse,
  ReleaseCatalog,
  SystemSafetySnapshot,
  TelemetrySnapshot,
  TunerRuntimeSnapshot,
} from "../types/speedia";
import type { DesktopTransport, WebPanelStatusSnapshot } from "./types";

export function createTauriTransport(): DesktopTransport {
  return {
    getAppInfo: () => invoke<AppInfo>("get_app_info"),
    detectHardware: () => invoke<HardwareFingerprint>("detect_hardware"),
    exportHwProfileV1: () =>
      invoke<HwProfileExportResponse>("export_hw_profile_v1"),
    getModelSizeRecommendation: () =>
      invoke<ModelSizeRecommendation>("get_model_size_recommendation"),
    planModel: (modelPath, targetCtx, kvCacheType) =>
      invoke<PlanModelResponse>("plan_model", {
        modelPath,
        targetCtx,
        kvCacheType,
      }),
    pickModelFile: () => invoke<string | null>("pick_model_file"),
    listEngines: () => invoke<EngineListResponse>("list_engines"),
    setEngineKind: (kind) =>
      invoke<EngineListResponse>("set_engine_kind", { kind }),
    setEngineRequireApiKey: (requireApiKey) =>
      invoke<EngineListResponse>("set_engine_require_api_key", {
        requireApiKey,
      }),
    getActiveEngineApiKey: () =>
      invoke<string | null>("get_active_engine_api_key"),
    getLocalRouterBridgeStatus: () =>
      invoke<LocalRouterBridgeStatus>("get_local_router_bridge_status"),
    setLocalRouterBridge: (enabled) =>
      invoke<LocalRouterBridgeStatus>("set_local_router_bridge", { enabled }),
    getOllamaStatus: () => invoke<OllamaDiscoveryInfo>("get_ollama_status"),
    pickOllamaBinary: () =>
      invoke<EngineListResponse | null>("pick_ollama_binary"),
    clearOllamaBinary: () => invoke<EngineListResponse>("clear_ollama_binary"),
    selectEngine: (selectedId) =>
      invoke<EngineListResponse>("select_engine", { selectedId }),
    pickCustomEngineBinary: () =>
      invoke<EngineListResponse | null>("pick_custom_engine_binary"),
    clearCustomEnginePath: () =>
      invoke<EngineListResponse>("clear_custom_engine_path"),
    fetchLlamaReleases: () => invoke<ReleaseCatalog>("fetch_llama_releases"),
    downloadLlamaRelease: (tag, assetName) =>
      invoke<InstalledEngineEntry>("download_llama_release", {
        tag,
        assetName,
      }),
    acceptManagedEngine: (id) =>
      invoke<InstalledEngineEntry>("accept_managed_engine", { id }),
    probeEngine: () => invoke<EngineProbeResult>("probe_engine"),
    previewEngineCommand: (config) =>
      invoke<CommandPreviewResponse>("preview_engine_command", { config }),
    previewOllamaCommand: (config, modelName, idleTimeoutSecs) =>
      invoke<CommandPreviewResponse>("preview_ollama_command", {
        config,
        modelName,
        idleTimeoutSecs,
      }),
    startOllamaEngine: (config, modelName, options) =>
      invoke<EngineRuntimeSnapshot>("start_ollama_engine", {
        config,
        modelName,
        options,
      }),
    launchWithProfile: (profileId, modelPath, configOverride, options) =>
      invoke<EngineRuntimeSnapshot>("launch_with_profile", {
        profileId,
        modelPath,
        configOverride,
        options,
      }),
    stopEngine: () => invoke<EngineRuntimeSnapshot>("stop_engine"),
    restartEngine: () => invoke<EngineRuntimeSnapshot>("restart_engine"),
    getEngineStatus: () => invoke<EngineRuntimeSnapshot>("get_engine_status"),
    getEngineLogs: (sinceSeq, limit) =>
      invoke<LogSnapshot>("get_engine_logs", { sinceSeq, limit }),
    clearEngineLogs: () => invoke<void>("clear_engine_logs"),
    getSystemSafetyStatus: () =>
      invoke<SystemSafetySnapshot>("get_system_safety_status"),
    updateSystemSafetySettings: (
      switchPowerPlan,
      switchPowerPlanOnBattery,
      processPriority,
      dryRun,
    ) =>
      invoke<SystemSafetySnapshot>("update_system_safety_settings", {
        switchPowerPlan,
        switchPowerPlanOnBattery,
        processPriority,
        dryRun,
      }),
    dismissRecoveryNotice: () =>
      invoke<SystemSafetySnapshot>("dismiss_recovery_notice"),
    getQuarantineNotices: () => invoke<string[]>("get_quarantine_notices"),
    dismissQuarantineNotices: () => invoke<void>("dismiss_quarantine_notices"),
    clearDryRunLog: () => invoke<SystemSafetySnapshot>("clear_dry_run_log"),
    setUiLanguage: (lang) => invoke<void>("set_ui_language", { lang }),
    getParamCatalog: () => invoke<ParamCatalog>("get_param_catalog"),
    listProfiles: (modelPath) =>
      invoke<ProfileCatalogResponse>("list_profiles", { modelPath }),
    setActiveProfile: (profileId, applyToRunning) =>
      invoke<ProfileCatalogResponse>("set_active_profile", {
        profileId,
        applyToRunning,
      }),
    saveCustomProfile: (id, name, goal, description, config) =>
      invoke<ProfileCatalogResponse>("save_custom_profile", {
        id,
        name,
        goal,
        description,
        config,
      }),
    deleteCustomProfile: (profileId) =>
      invoke<ProfileCatalogResponse>("delete_custom_profile", { profileId }),
    exportProfileJson: (profileId, modelPath) =>
      invoke<string | null>("export_profile_json", { profileId, modelPath }),
    importProfileJson: () =>
      invoke<ProfileCatalogResponse | null>("import_profile_json"),
    getTunerStatus: (modelPath) =>
      invoke<TunerRuntimeSnapshot>("get_tuner_status", { modelPath }),
    startAutotune: (modelPath, goal, options) =>
      invoke<TunerRuntimeSnapshot>("start_autotune", {
        modelPath,
        goal,
        options,
      }),
    cancelAutotune: () => invoke<TunerRuntimeSnapshot>("cancel_autotune"),
    clearTunerCheckpoint: () =>
      invoke<TunerRuntimeSnapshot>("clear_tuner_checkpoint"),
    clearBenchCache: () => invoke<TunerRuntimeSnapshot>("clear_bench_cache"),
    exportBenchReportV1: (modelPath, goal) =>
      invoke<BenchReportExportResponse>("export_bench_report_v1", {
        modelPath,
        goal,
      }),
    saveBenchReportV1Dialog: (modelPath, goal) =>
      invoke<string | null>("save_bench_report_v1_dialog", {
        modelPath,
        goal,
      }),
    importBenchReportV1Dialog: (modelPath) =>
      invoke<ImportedBenchReportPreview | null>(
        "import_bench_report_v1_dialog",
        { modelPath },
      ),
    addModelFolder: () => invoke<ModelScanResult | null>("add_model_folder"),
    removeModelFolder: (folder) =>
      invoke<ModelScanResult>("remove_model_folder", { folder }),
    scanModels: () => invoke<ModelScanResult>("scan_models"),
    listModels: () => invoke<ModelScanResult>("list_models"),
    setTelemetryPanelVisible: (visible) =>
      invoke<TelemetrySnapshot>("set_telemetry_panel_visible", { visible }),
    getTelemetrySnapshot: () =>
      invoke<TelemetrySnapshot>("get_telemetry_snapshot"),
    getWebPanelStatus: () =>
      invoke<WebPanelStatusSnapshot>("get_web_panel_status"),
    configureWebPanel: (enabled, port) =>
      invoke<WebPanelStatusSnapshot>("configure_web_panel", { enabled, port }),
    generateWebPanelLink: () =>
      invoke<WebPanelStatusSnapshot>("generate_web_panel_link"),
    generateWebPanelChatLink: () => invoke<string>("generate_web_panel_chat_link"),
    rotateWebPanelToken: () =>
      invoke<WebPanelStatusSnapshot>("rotate_web_panel_token"),
    getOnboardingCompleted: () => invoke<boolean>("get_onboarding_completed"),
    setOnboardingCompleted: (completed) =>
      invoke<boolean>("set_onboarding_completed", { completed }),
    listen: async <T,>(event: string, handler: (payload: T) => void) => {
      const unlisten = await listen<T>(event, (ev) => handler(ev.payload));
      return unlisten;
    },
  };
}
