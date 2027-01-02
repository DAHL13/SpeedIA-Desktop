import type {
  AppInfo,
  BenchReportExportResponse,
  CommandPreviewResponse,
  EngineConfig,
  EngineKind,
  EngineListResponse,
  EngineNoteCode,
  EngineProbeResult,
  EngineRuntimeSnapshot,
  EngineStatus,
  FitStatus,
  HardwareFingerprint,
  HwProfileExportResponse,
  ImportedBenchReportPreview,
  InstalledEngineEntry,
  KvCacheType,
  LifecycleOptions,
  LocalRouterBridgeStatus,
  LogEntry,
  LogSnapshot,
  ModelArchitectureKind,
  ModelPerformance,
  ModelScanResult,
  ModelSizeRecommendation,
  MultipartStatus,
  OllamaDiscoveryInfo,
  OptimizationGoal,
  ParamCatalog,
  PartialCacheNotice,
  PlanModelResponse,
  ProcessPriority,
  ProfileCatalogResponse,
  ProfileChangedEvent,
  ReleaseCatalog,
  SafetyWarning,
  SystemSafetySnapshot,
  TelemetrySample,
  TelemetrySnapshot,
  TunerRuntimeSnapshot,
  TunerStartOptions,
} from "../types/speedia";

export interface WebPanelStatusSnapshot {
  enabled: boolean;
  running: boolean;
  bind_host: string;
  configured_port: number | null;
  active_port: number | null;
  url_with_token: string | null;
  active_sessions: number;
  sse_clients: number;
  last_error: string | null;
}

export interface WebSessionResponse {
  mode: "web";
  csrf_token: string;
  app_info: AppInfo;
  active_profile_id: string | null;
}

export interface WebStatusResponse {
  engine_kind: EngineKind;
  preferred_engine_kind: EngineKind;
  status: EngineStatus;
  endpoint: string | null;
  pid: number | null;
  active_model_name: string | null;
  active_model_id: string | null;
  active_profile_id: string | null;
  restart_attempts: number;
  max_restart_attempts: number;
  auto_restart_enabled: boolean;
  idle_timeout_secs: number | null;
  idle_remaining_secs: number | null;
  last_note: string | null;
  last_note_code: EngineNoteCode | null;
  safety_warnings: SafetyWarning[];
  metrics_enabled: boolean;
  tuner_running: boolean;
  chat_proxy_available?: boolean;
}

export interface WebModelEntry {
  id: string;
  name: string;
  total_size_bytes: number;
  architecture: string;
  quantization_label: string;
  parameter_label: string | null;
  architecture_kind: ModelArchitectureKind;
  max_context_tokens: number;
  fit_max_context_tokens: number;
  multipart: MultipartStatus;
  fit_status: FitStatus;
  fits: boolean;
  performance: ModelPerformance;
}

export interface WebModelsResponse {
  models: WebModelEntry[];
  scanned_at_unix_ms: number;
}

export type WebProfileSpeedSource =
  | "none"
  | "measured"
  | "partial"
  | "estimated";

export interface WebProfileEntry {
  id: string;
  name: string;
  goal: OptimizationGoal;
  builtin: boolean;
  description: string | null;
  bench_tg_tps: number | null;
  bench_pp_tps: number | null;
  is_estimated: boolean;
  speed_source: WebProfileSpeedSource;
  ctx_size: number | null;
  threads: number | null;
  gpu_layers: number | null;
  cache_type_k: KvCacheType | null;
}

export interface WebProfilesResponse {
  active_profile_id: string;
  profiles: WebProfileEntry[];
  partial_cache?: PartialCacheNotice | null;
}

export interface WebLogsResponse {
  lines: LogEntry[];
  next_seq: number;
}

export interface WebEventHandlers {
  onOpen?: () => void;
  onStatus?: (status: WebStatusResponse) => void;
  onTelemetry?: (sample: TelemetrySample) => void;
  onLog?: (entry: LogEntry) => void;
  onProfileChanged?: (event: ProfileChangedEvent) => void;
  onError?: () => void;
}

export class WebSessionExpiredError extends Error {
  public readonly status: number;

  constructor(status: number, message = "Web panel session expired") {
    super(message);
    this.name = "WebSessionExpiredError";
    this.status = status;
  }
}

/** Closed-list HTTP + SSE transport for the local web panel (Decisions D21–D26). */
export interface WebPanelTransport {
  getSession(): Promise<WebSessionResponse>;
  getStatus(): Promise<WebStatusResponse>;
  getTelemetry(): Promise<TelemetrySnapshot>;
  getModels(): Promise<WebModelsResponse>;
  getProfiles(): Promise<WebProfilesResponse>;
  getLogs(): Promise<WebLogsResponse>;
  startEngine(modelId: string, profileId: string): Promise<WebStatusResponse>;
  stopEngine(): Promise<WebStatusResponse>;
  subscribeEvents(handlers: WebEventHandlers): () => void;
}

/** Full desktop Tauri IPC transport. */
export interface DesktopTransport {
  getAppInfo(): Promise<AppInfo>;
  detectHardware(): Promise<HardwareFingerprint>;
  exportHwProfileV1(): Promise<HwProfileExportResponse>;
  getModelSizeRecommendation(): Promise<ModelSizeRecommendation>;
  planModel(
    modelPath: string,
    targetCtx: number | null,
    kvCacheType: KvCacheType,
  ): Promise<PlanModelResponse>;
  pickModelFile(): Promise<string | null>;
  listEngines(): Promise<EngineListResponse>;
  setEngineKind(kind: EngineKind): Promise<EngineListResponse>;
  setEngineRequireApiKey(requireApiKey: boolean): Promise<EngineListResponse>;
  getActiveEngineApiKey(): Promise<string | null>;
  getLocalRouterBridgeStatus(): Promise<LocalRouterBridgeStatus>;
  setLocalRouterBridge(enabled: boolean): Promise<LocalRouterBridgeStatus>;
  getOllamaStatus(): Promise<OllamaDiscoveryInfo>;
  pickOllamaBinary(): Promise<EngineListResponse | null>;
  clearOllamaBinary(): Promise<EngineListResponse>;
  selectEngine(selectedId: string): Promise<EngineListResponse>;
  pickCustomEngineBinary(): Promise<EngineListResponse | null>;
  clearCustomEnginePath(): Promise<EngineListResponse>;
  fetchLlamaReleases(): Promise<ReleaseCatalog>;
  downloadLlamaRelease(
    tag: string,
    assetName: string,
  ): Promise<InstalledEngineEntry>;
  acceptManagedEngine(id: string): Promise<InstalledEngineEntry>;
  probeEngine(): Promise<EngineProbeResult>;
  previewEngineCommand(config: EngineConfig): Promise<CommandPreviewResponse>;
  previewOllamaCommand(
    config: EngineConfig,
    modelName: string | null,
    idleTimeoutSecs: number | null,
  ): Promise<CommandPreviewResponse>;
  startOllamaEngine(
    config: EngineConfig,
    modelName: string | null,
    options: LifecycleOptions,
  ): Promise<EngineRuntimeSnapshot>;
  launchWithProfile(
    profileId: string,
    modelPath: string,
    configOverride: EngineConfig | null,
    options: LifecycleOptions,
  ): Promise<EngineRuntimeSnapshot>;
  stopEngine(): Promise<EngineRuntimeSnapshot>;
  restartEngine(): Promise<EngineRuntimeSnapshot>;
  getEngineStatus(): Promise<EngineRuntimeSnapshot>;
  getEngineLogs(
    sinceSeq: number | null,
    limit: number,
  ): Promise<LogSnapshot>;
  clearEngineLogs(): Promise<void>;
  getSystemSafetyStatus(): Promise<SystemSafetySnapshot>;
  updateSystemSafetySettings(
    switchPowerPlan: boolean,
    switchPowerPlanOnBattery: boolean,
    processPriority: ProcessPriority,
    dryRun: boolean,
  ): Promise<SystemSafetySnapshot>;
  dismissRecoveryNotice(): Promise<SystemSafetySnapshot>;
  getQuarantineNotices(): Promise<string[]>;
  dismissQuarantineNotices(): Promise<void>;
  clearDryRunLog(): Promise<SystemSafetySnapshot>;
  setUiLanguage(lang: string): Promise<void>;
  getParamCatalog(): Promise<ParamCatalog>;
  listProfiles(modelPath: string | null): Promise<ProfileCatalogResponse>;
  setActiveProfile(
    profileId: string,
    applyToRunning: boolean,
  ): Promise<ProfileCatalogResponse>;
  saveCustomProfile(
    id: string | null,
    name: string,
    goal: OptimizationGoal,
    description: string | null,
    config: EngineConfig,
  ): Promise<ProfileCatalogResponse>;
  deleteCustomProfile(profileId: string): Promise<ProfileCatalogResponse>;
  exportProfileJson(
    profileId: string,
    modelPath: string | null,
  ): Promise<string | null>;
  importProfileJson(): Promise<ProfileCatalogResponse | null>;
  getTunerStatus(modelPath: string | null): Promise<TunerRuntimeSnapshot>;
  startAutotune(
    modelPath: string,
    goal: OptimizationGoal,
    options: TunerStartOptions,
  ): Promise<TunerRuntimeSnapshot>;
  cancelAutotune(): Promise<TunerRuntimeSnapshot>;
  clearTunerCheckpoint(): Promise<TunerRuntimeSnapshot>;
  clearBenchCache(): Promise<TunerRuntimeSnapshot>;
  exportBenchReportV1(
    modelPath: string,
    goal: OptimizationGoal | null,
  ): Promise<BenchReportExportResponse>;
  saveBenchReportV1Dialog(
    modelPath: string,
    goal: OptimizationGoal | null,
  ): Promise<string | null>;
  importBenchReportV1Dialog(
    modelPath: string | null,
  ): Promise<ImportedBenchReportPreview | null>;
  addModelFolder(): Promise<ModelScanResult | null>;
  removeModelFolder(folder: string): Promise<ModelScanResult>;
  scanModels(): Promise<ModelScanResult>;
  listModels(): Promise<ModelScanResult>;
  setTelemetryPanelVisible(visible: boolean): Promise<TelemetrySnapshot>;
  getTelemetrySnapshot(): Promise<TelemetrySnapshot>;
  getWebPanelStatus(): Promise<WebPanelStatusSnapshot>;
  configureWebPanel(
    enabled: boolean,
    port: number | null,
  ): Promise<WebPanelStatusSnapshot>;
  generateWebPanelLink(): Promise<WebPanelStatusSnapshot>;
  generateWebPanelChatLink(): Promise<string>;
  rotateWebPanelToken(): Promise<WebPanelStatusSnapshot>;
  getOnboardingCompleted(): Promise<boolean>;
  setOnboardingCompleted(completed: boolean): Promise<boolean>;
  listen<T>(event: string, handler: (payload: T) => void): Promise<() => void>;
}

export type DetectedTransport =
  | { kind: "tauri"; desktop: DesktopTransport; appInfo: AppInfo }
  | { kind: "web"; web: WebPanelTransport; session: WebSessionResponse }
  | { kind: "web_unauthenticated"; status: number }
  | { kind: "preview" };
