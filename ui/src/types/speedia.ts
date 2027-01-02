export type Detected<T> =
  | { status: "known"; value: T }
  | { status: "unknown"; reason: string };

export type GpuKind = "integrated" | "dedicated" | "unknown";
export type GpuSource = "engine" | "system" | "merged";
export type PowerState = "ac" | "battery";
export type KvCacheType = "f16" | "q8_0" | "q4_0";
export type FlashAttnMode = "auto" | "on" | "off";
export type FitStatus = "fits" | "fits_tight" | "does_not_fit";
export type AlternativeKind =
  | "lower_context"
  | "quantized_kv_cache"
  | "cpu_gpu_split"
  | "moe_expert_offload"
  | "lower_quantization";

export type PlanWarningCode =
  | "kv_estimate_is_upper_bound"
  | "sliding_window_reduces_actual_kv"
  | "integrated_gpu_shared_memory"
  | "available_ram_unknown_fallback"
  | "split_model_incomplete"
  | "tight_memory_headroom"
  | "does_not_fit";

export type QuantizationType =
  | string
  | { unknown: { file_type: number | null } };

export interface AppInfo {
  name: string;
  version: string;
  platform: string;
  platform_supported: boolean;
}

export interface CpuInfo {
  model: Detected<string>;
  arch: string;
  physical_cores: Detected<number>;
  logical_cores: Detected<number>;
  instruction_sets: string[];
}

export interface RamInfo {
  total_bytes: Detected<number>;
  available_bytes: Detected<number>;
  speed_mts: Detected<number>;
  channels: Detected<number>;
  memory_type: Detected<string>;
  module_count: Detected<number>;
}

export interface GpuInfo {
  name: string;
  vendor: string | null;
  kind: GpuKind;
  vram_total_bytes: Detected<number>;
  vram_free_bytes: Detected<number>;
  shared_memory_bytes: Detected<number>;
  backend: Detected<string>;
  engine_device_id: string | null;
  source: GpuSource;
}

export interface OsInfo {
  family: string;
  name: Detected<string>;
  version: Detected<string>;
}

export type GpuDetectionNoteCode =
  | "os_api_fallback"
  | "engine_reported_no_gpus"
  | "probe_and_os_failed";

export interface HwProfileV1 {
  schema: "speedia-hw-profile";
  schemaVersion: 1;
  ramGb: number;
  ramType?: "ddr4" | "ddr5" | "lpddr" | "unified" | "unknown";
  gpuMemoryType: "dedicated" | "uma" | "unified" | "none";
  vramGb?: number;
  cpuVendor?: "intel" | "amd" | "apple" | "other";
  cpuCores?: number;
  cpuModel?: string;
}

export interface HwProfileExportResponse {
  profile: HwProfileV1;
  json: string;
  saved_to_config: boolean;
}

export interface HardwareFingerprint {
  schema: string;
  cpu: CpuInfo;
  ram: RamInfo;
  gpus: GpuInfo[];
  gpu_detection_note: string | null;
  gpu_detection_note_code?: GpuDetectionNoteCode | null;
  os: OsInfo;
  power: Detected<PowerState>;
}

export interface GgufMetadata {
  version: number;
  tensor_count: number;
  metadata_kv_count: number;
  architecture: string;
  name: string | null;
  size_label?: string | null;
  general_type?: string | null;
  file_type: number | null;
  quantization: QuantizationType;
  quantization_version: number | null;
  n_layer: number;
  n_embd: number;
  n_head: number;
  n_head_kv: number;
  key_length: number | null;
  value_length: number | null;
  context_length: number;
  sliding_window: number | null;
  expert_count: number | null;
  expert_used_count: number | null;
  split_count?: number | null;
  split_no?: number | null;
}

export interface ModelInfo {
  schema: string;
  path: string;
  file_size_bytes: number;
  fast_hash: string;
  metadata: GgufMetadata;
  split_files_found?: number | null;
  split_files_missing?: number | null;
}

export interface RamBreakdown {
  total_bytes: number;
  available_bytes: number;
  budget_bytes: number;
  os_reserve_bytes: number;
  model_weights_bytes: number;
  kv_cache_bytes: number;
  compute_buffers_bytes: number;
  required_bytes: number;
  fits: boolean;
}

export interface VramBreakdown {
  gpu_name: string;
  total_vram_bytes: number;
  usable_vram_bytes: number;
  budget_bytes: number;
  layers_offloaded: number;
  total_layers: number;
  model_weights_bytes: number;
  kv_cache_bytes: number;
  compute_buffers_bytes: number;
  required_bytes: number;
  fits: boolean;
}

export interface PlanRecommendations {
  suggested_mmap: boolean;
  suggested_mlock: boolean;
  suggested_gpu_layers: number | null;
  suggested_cpu_moe: boolean;
}

export interface PlanAlternative {
  kind: AlternativeKind;
  label: string;
  fits: boolean;
  target_ctx: number;
  kv_cache_type: KvCacheType;
  gpu_layers: number | null;
  cpu_moe: boolean;
  quantization: string;
  estimated_ram_required_bytes: number;
  estimated_vram_required_bytes: number | null;
}

export interface PlanWarning {
  code: PlanWarningCode;
  message: string;
}

export interface MemoryPlan {
  schema: string;
  fits: boolean;
  status: FitStatus;
  target_ctx: number;
  max_context_tokens: number;
  kv_cache_type: KvCacheType;
  kv_is_upper_bound: boolean;
  ram: RamBreakdown;
  vram: VramBreakdown | null;
  recommendations: PlanRecommendations;
  alternatives: PlanAlternative[];
  warnings: PlanWarning[];
}

export interface PlanModelResponse {
  hardware: HardwareFingerprint;
  model: ModelInfo;
  plan: MemoryPlan;
}

export type EngineSource = "user_path" | "managed_download" | "system_path";
export type EngineKind = "llama_cpp" | "ollama";
export type OllamaModelSource = "live_api" | "local_manifest";
export type SizeFitEstimate =
  | "unknown"
  | "fits"
  | "fits_tight"
  | "does_not_fit";

export type ModelSizeRecommendationStatus =
  | "recommended"
  | "insufficient_memory"
  | "unknown";

export type ModelSizeUnknownReason =
  | "memory_unknown"
  | "insufficient_free_memory";

export interface ModelSizeRecommendation {
  status: ModelSizeRecommendationStatus;
  reason: ModelSizeUnknownReason | null;
  recommended_min_bytes: number | null;
  recommended_max_bytes: number | null;
  tight_max_bytes: number | null;
  max_with_ram_offload_bytes: number | null;
  ram_budget_bytes: number | null;
  vram_budget_bytes: number | null;
  reference_kv_bytes: number;
  reference_context_tokens: number;
  has_dedicated_gpu: boolean;
  integrated_gpu_shared_memory: boolean;
}

export interface OllamaModelInfo {
  name: string;
  size_bytes: number | null;
  family: string | null;
  parameter_size: string | null;
  quantization_level: string | null;
  modified_at?: string | null;
  source: OllamaModelSource;
  size_fit_estimate?: SizeFitEstimate;
}

export interface OllamaDiscoveryInfo {
  installed: boolean;
  binary_path: string | null;
  version: string | null;
  models: OllamaModelInfo[];
  port: number;
  selected_model: string | null;
  server_running: boolean;
}
export type EngineBackend =
  | "vulkan"
  | "metal"
  | "cuda"
  | "rocm"
  | "sycl"
  | "opencl"
  | "openvino"
  | "cpu";

export interface DiscoveredEngine {
  id: string;
  label: string;
  source: EngineSource;
  binary_path: string;
  tag: string | null;
  backend: string | null;
  asset_name?: string | null;
  sha256?: string | null;
  companion_asset_name?: string | null;
  companion_sha256?: string | null;
  accepted: boolean;
}

export type ProcessPriority = "normal" | "above_normal" | "high";

export type SafetyWarningCode =
  | "power_plan_missing"
  | "power_plan_skipped_on_battery"
  | "power_plan_unsupported"
  | "power_plan_already_optimal"
  | "power_plan_switch_failed"
  | "power_plan_restore_failed"
  | "process_priority_unsupported"
  | "process_priority_failed"
  | "mlock_fallback"
  | "recovery_skipped_active_engine"
  | "dry_run_simulated"
  | "directory_permissions_failed";

export interface SafetyWarning {
  code: SafetyWarningCode;
  message: string;
}

export type DryRunPhase = "apply" | "restore" | "recover";

export interface DryRunRecord {
  timestamp_unix_ms: number;
  phase: DryRunPhase;
  description: string;
}

export interface PowerPlan {
  id: string;
  name: string;
  degraded?: boolean;
}

export type RestoreAction =
  | {
      kind: "power_plan";
      original_plan_id: string;
      original_plan_name: string;
      target_plan_id: string;
      target_plan_name: string | null;
    }
  | {
      kind: "process_priority";
      pid: number;
      original_priority: ProcessPriority;
      target_priority: ProcessPriority;
    };

export interface RestoreEntry {
  id: string;
  created_at_unix_ms: number;
  owner_pid: number;
  session_id?: string | null;
  engine_pid: number | null;
  engine_process_created_at_100ns?: number | null;
  engine_image_name?: string | null;
  action: RestoreAction;
}

export interface SystemTuningOptions {
  switch_power_plan: boolean;
  switch_power_plan_on_battery: boolean;
  process_priority: ProcessPriority;
  dry_run: boolean;
}

export interface RestoredActionSummary {
  kind: string;
  summary: string;
  original_plan_id: string | null;
  original_plan_name: string | null;
  pid: number | null;
}

export interface SystemTuningOutcome {
  applied_power_plan: PowerPlan | null;
  original_power_plan: PowerPlan | null;
  applied_priority: ProcessPriority | null;
  dry_run: boolean;
  warnings: SafetyWarning[];
  dry_run_records: DryRunRecord[];
}

export interface RecoveryReport {
  found_pending_entries: boolean;
  recovered: boolean;
  dry_run: boolean;
  restored_actions: RestoredActionSummary[];
  skipped_active_pids: number[];
  warnings: SafetyWarning[];
  dry_run_records: DryRunRecord[];
  remaining_entries: number;
  journal_error?: string | null;
}

export interface SystemSafetySnapshot {
  platform_name: string;
  platform_supported: boolean;
  supports_tray: boolean;
  can_elevate_process_priority?: boolean;
  active_power_plan: PowerPlan | null;
  available_power_plans: PowerPlan[];
  high_performance_plan_id: string | null;
  switch_power_plan: boolean;
  switch_power_plan_on_battery: boolean;
  process_priority: ProcessPriority;
  dry_run: boolean;
  journal_path: string;
  pending_journal_entries: RestoreEntry[];
  journal_error?: string | null;
  last_applied: SystemTuningOutcome | null;
  last_recovery: RecoveryReport | null;
  recovery_dismissed: boolean;
  dry_run_log: DryRunRecord[];
  runtime_warnings: SafetyWarning[];
}

export interface EngineSettings {
  schema: string;
  active_engine_kind?: EngineKind;
  custom_binary_path: string | null;
  selected_engine_id: string | null;
  ollama_binary_path?: string | null;
  ollama_port?: number;
  ollama_model?: string | null;
  host: string;
  port: number;
  idle_timeout_secs: number | null;
  auto_restart: boolean;
  max_restart_attempts: number;
  switch_power_plan?: boolean;
  switch_power_plan_on_battery?: boolean;
  process_priority?: ProcessPriority;
  system_dry_run?: boolean;
  last_model_path?: string | null;
  model_folders?: string[];
  web_panel_enabled?: boolean;
  web_panel_port?: number | null;
  onboarding_completed?: boolean;
  require_api_key?: boolean;
  allow_local_router_bridge?: boolean;
}

export interface LocalRouterBridgeStatus {
  enabled: boolean;
  router_detected: boolean;
  session_file_active: boolean;
  desktop_portable: boolean;
}

export interface EngineListResponse {
  engines: DiscoveredEngine[];
  settings: EngineSettings;
  ollama?: OllamaDiscoveryInfo;
}

export interface CompanionAsset {
  asset_name: string;
  size_bytes: number;
  sha256: string | null;
  download_url: string;
}

export interface ReleaseAssetOption {
  tag: string;
  published_at: string | null;
  prerelease: boolean;
  asset_name: string;
  backend: EngineBackend;
  backend_detail: string;
  size_bytes: number;
  sha256: string | null;
  download_url: string;
  companion_asset: CompanionAsset | null;
}

export interface ReleaseCatalog {
  tag: string;
  published_at: string | null;
  prerelease: boolean;
  os: string;
  arch: string;
  assets: ReleaseAssetOption[];
}

export interface InstalledEngineEntry {
  id: string;
  tag: string;
  backend: EngineBackend;
  backend_detail: string;
  asset_name: string;
  install_dir: string;
  binary_path: string;
  sha256: string;
  sha256_verified?: boolean;
  companion_asset_name?: string | null;
  companion_sha256?: string | null;
  size_bytes: number;
  accepted_by_user: boolean;
  installed_at_unix: number;
}

export interface SupportedFlags {
  flags: string[];
  flash_attn_style: "boolean_flag" | "value_flag" | "unknown";
}

export interface EngineDeviceInfo {
  id: string;
  backend: string;
  name: string;
  vram_total_bytes: number | null;
  vram_free_bytes: number | null;
}

export interface EngineFitCapability {
  has_fit_flag: boolean;
  fit_params_binary: string | null;
}

export interface EngineProbeResult {
  binary_path: string;
  version: string | null;
  supported_flags: SupportedFlags;
  devices: EngineDeviceInfo[];
  backends: string[];
  fit: EngineFitCapability;
}

export interface EngineConfig {
  schema: string;
  model_path: string;
  host: string;
  port: number;
  threads: number | null;
  gpu_layers: number | null;
  ctx_size: number | null;
  batch_size: number | null;
  ubatch_size: number | null;
  flash_attn: FlashAttnMode | null;
  cache_type_k: KvCacheType | null;
  cache_type_v: KvCacheType | null;
  no_mmap: boolean;
  mlock: boolean;
  no_op_offload?: boolean;
  cpu_moe: boolean;
  n_cpu_moe: number | null;
  override_tensors: string[];
  metrics?: boolean;
}

export type OmittedFlagReasonCode =
  | "unsupported_by_build"
  | "boolean_flash_attn_only"
  | "not_supported_by_ollama";

export interface OmittedFlagWarning {
  param: string;
  flag: string;
  reason: string;
  reason_code?: OmittedFlagReasonCode;
}

export interface CommandBuildResult {
  args: string[];
  omitted_flags: OmittedFlagWarning[];
}

export interface CommandPreviewResponse {
  args: string[];
  command_line: string;
  omitted_flags: OmittedFlagWarning[];
  env_vars?: [string, string][];
}

export type OptimizationGoal = "fast" | "long_context" | "lightweight";

export type ParamType = "integer" | "boolean" | "enum" | "string" | "string_list";

export type ParamRisk = "safe" | "advanced" | "may_reduce_quality";

export type ParamCategory =
  | "compute"
  | "memory"
  | "attention_kv"
  | "moe"
  | "network"
  | "internal";

export interface LocalizedText {
  en: string;
  es: string;
}

export interface ParamOption {
  value: string;
  label: LocalizedText;
}

export interface ParamRange {
  min: number;
  max: number;
  step: number | null;
}

export interface ParamDefinition {
  id: string;
  flag: string;
  aliases: string[];
  param_type: ParamType;
  nullable: boolean;
  range: ParamRange | null;
  options: ParamOption[];
  default: unknown;
  risk: ParamRisk;
  category: ParamCategory;
  benchmarked: boolean;
  visible_in_advanced: boolean;
  label: LocalizedText;
  description: LocalizedText;
}

export interface ParamCatalog {
  schema: string;
  parameters: ParamDefinition[];
}

export type HeuristicNoteCode =
  | "battery_threads_reduced"
  | "context_capped_by_planner"
  | "context_capped_by_model"
  | "flash_attn_unsupported"
  | "memory_lock_enabled"
  | "memory_lock_skipped_tight"
  | "moe_cpu_offload_enabled"
  | "model_does_not_fit"
  | "lightweight_reduced_threads";

export interface HeuristicNote {
  code: HeuristicNoteCode;
  message: string;
}

export interface BenchResult {
  schema: string;
  config: EngineConfig;
  pp_tokens_per_sec: number;
  tg_tokens_per_sec: number;
  repetitions: number;
  power_state: PowerState | null;
  engine_version: string | null;
  is_estimated?: boolean;
}

export interface Profile {
  schema: string;
  id: string;
  name: string;
  goal: OptimizationGoal;
  builtin: boolean;
  description: string | null;
  config: EngineConfig;
  bench_result: BenchResult | null;
  updated_at_unix_ms: number;
}

export interface ResolvedProfile {
  profile: Profile;
  plan: MemoryPlan | null;
  notes: HeuristicNote[];
}

export interface PartialCacheNotice {
  steps_done: number;
  steps_total: number;
}

export interface ProfileCatalogResponse {
  active_profile_id: string;
  profiles: ResolvedProfile[];
  hardware: HardwareFingerprint;
  model: ModelInfo | null;
  supported_flags: SupportedFlags | null;
  partial_cache?: PartialCacheNotice | null;
}

export interface ProfileChangedEvent {
  active_profile_id: string;
  restarted: boolean;
}

export interface AutoRestartConfig {
  enabled: boolean;
  max_attempts: number;
  backoff_ms: number;
}

export interface LifecycleOptions {
  idle_timeout_secs: number | null;
  auto_restart: AutoRestartConfig;
  startup_timeout_secs: number;
  system_tuning?: SystemTuningOptions;
  require_api_key?: boolean;
  allow_local_router_bridge?: boolean;
}

export type EngineStatus =
  | { state: "stopped" }
  | { state: "starting" }
  | { state: "running"; pid: number | null; endpoint: string }
  | { state: "unhealthy"; reason: string }
  | { state: "failed"; reason: string };

export type EngineNoteCode =
  | { kind: "retrying_without_mlock" }
  | { kind: "auto_restarting"; attempt: number; max_attempts: number }
  | { kind: "idle_unload_suspended_slots_http"; status_code: number }
  | { kind: "unloaded_due_to_inactivity" }
  | { kind: "ollama_preload_failed"; model: string };

export interface EngineRuntimeSnapshot {
  status: EngineStatus;
  engine_kind?: EngineKind;
  binary_path: string | null;
  active_model: string | null;
  endpoint: string | null;
  pid: number | null;
  command_args: string[];
  command_line: string | null;
  env_vars?: [string, string][];
  omitted_flags: OmittedFlagWarning[];
  restart_attempts: number;
  max_restart_attempts: number;
  auto_restart_enabled: boolean;
  idle_timeout_secs: number | null;
  idle_remaining_secs: number | null;
  last_note: string | null;
  last_note_code?: EngineNoteCode | null;
  log_file_path: string;
  safety_warnings?: SafetyWarning[];
  metrics_enabled?: boolean;
  api_key_protected?: boolean;
  router_bridge_active?: boolean;
}

export type LogStream = "stdout" | "stderr" | "system";

export interface LogEntry {
  seq: number;
  timestamp_unix_ms: number;
  stream: LogStream;
  line: string;
}

export interface LogSnapshot {
  lines: LogEntry[];
  next_seq: number;
  log_file_path: string;
}

export type TunerStep =
  | "defaults"
  | "baseline"
  | "community_seed"
  | "threads"
  | "gpu_layers"
  | "batch_size"
  | "ubatch_size"
  | "flash_attn"
  | "kv_cache"
  | "generating_profiles"
  | "completed"
  | "cancelled";

export type TrialOutcome =
  | "baseline"
  | "accepted"
  | "rejected_noise"
  | "rejected_slower"
  | "out_of_memory"
  | "failed";

export interface BenchMeasurement {
  pp_tokens_per_sec: number;
  tg_tokens_per_sec: number;
  pp_samples: number[];
  tg_samples: number[];
  repetitions: number;
  n_prompt: number;
  n_gen: number;
  warmup_discarded: boolean;
  elapsed_ms: number;
  throttling_detected: boolean;
  build_number: number | null;
  build_commit: string | null;
  backends: string | null;
}

export interface BenchTrial {
  step: TunerStep;
  candidate_label: string;
  config: EngineConfig;
  measurement: BenchMeasurement | null;
  outcome: TrialOutcome;
  tg_delta_percent: number | null;
  pp_delta_percent: number | null;
  note: string | null;
}

export interface TunedProfileEntry {
  profile: Profile;
  recommended_priority: ProcessPriority;
  estimated_only: boolean;
  plan: MemoryPlan;
}

export type EstimatedAlternativeKind =
  | "lower_quantization"
  | "quantized_kv_long_context"
  | "lightweight_cooler"
  | "cpu_only_fallback"
  | "gpu_offload";

export interface EstimatedAlternative {
  kind: EstimatedAlternativeKind;
  label: string;
  quantization: string | null;
  estimated_tg_tps: number;
  estimated_pp_tps: number;
  estimated_size_bytes: number | null;
  max_context_tokens: number | null;
  threads?: number | null;
  gpu_layers?: number | null;
  is_measured: boolean;
  fits: boolean;
}

export interface BenchCacheKey {
  model_fast_hash: string;
  quantization: string;
  engine_version: string;
  engine_backends: string[];
  hardware_hash: string;
  power_state: string;
  goal: OptimizationGoal;
  allow_kv_quality_loss: boolean;
  workload_signature: string;
  baseline_reference: string;
}

export interface TunerReport {
  schema: string;
  cache_key: BenchCacheKey;
  cache_key_digest: string;
  from_cache: boolean;
  completed: boolean;
  budget_exhausted: boolean;
  steps_done?: number | null;
  steps_total?: number | null;
  saved_to_cache?: boolean;
  selected_goal: OptimizationGoal;
  model_name: string;
  quantization: string;
  engine_version: string | null;
  power_state: PowerState | null;
  extended_thermal_test: boolean;
  throttling_detected: boolean;
  elapsed_ms: number;
  defaults_config?: EngineConfig | null;
  defaults_pp_tps?: number | null;
  defaults_tg_tps?: number | null;
  baseline_config: EngineConfig;
  baseline_pp_tps: number;
  baseline_tg_tps: number;
  chosen_config: EngineConfig;
  chosen_pp_tps: number;
  chosen_tg_tps: number;
  tg_improvement_percent: number;
  pp_improvement_percent: number;
  tg_delta_vs_defaults_percent?: number | null;
  pp_delta_vs_defaults_percent?: number | null;
  tg_delta_vs_heuristic_percent?: number;
  pp_delta_vs_heuristic_percent?: number;
  defaults_were_already_best?: boolean;
  heuristic_was_already_best: boolean;
  profiles: TunedProfileEntry[];
  trials: BenchTrial[];
  alternatives: EstimatedAlternative[];
  warnings: string[];
}

export interface TunerProgressEvent {
  phase: TunerStep;
  completed_trials: number;
  estimated_total_trials: number;
  percent: number;
  elapsed_secs: number;
  budget_secs: number;
  current_candidate_label: string;
  baseline_tg: number | null;
  best_tg: number | null;
  best_pp: number | null;
  last_trial: BenchTrial | null;
  resumed_from_checkpoint: boolean;
  notice?: string | null;
}

export type BenchPowerState = "ac" | "battery" | "unknown";

export type BenchEngineKind = "llama_cpp";

export interface ShareableBenchConfig {
  threads: number | null;
  gpuLayers: number | null;
  ctxSize: number | null;
  batchSize: number | null;
  ubatchSize: number | null;
  flashAttn: FlashAttnMode | null;
  cacheTypeK: KvCacheType | null;
  cacheTypeV: KvCacheType | null;
  noMmap: boolean;
  mlock: boolean;
  noOpOffload: boolean;
  cpuMoe: boolean;
  nCpuMoe: number | null;
}

export interface BenchHardwareSummary {
  profile: HwProfileV1;
  osFamily: string;
  cpuArch: string;
  ramSpeedMts?: number | null;
  ramChannels?: number | null;
  gpuName?: string | null;
  gpuBackend?: string | null;
  powerState: BenchPowerState;
  hardwareHash: string;
}

export interface BenchModelSummary {
  modelFastHash: string;
  name: string;
  architecture: string;
  sizeLabel?: string | null;
  quantization: string;
  fileSizeBytes: number;
  isMoe: boolean;
  expertCount?: number | null;
  expertUsedCount?: number | null;
}

export interface BenchEngineSummary {
  kind: BenchEngineKind;
  version: string;
  backends: string[];
}

export interface BenchWorkloadSummary {
  goal: OptimizationGoal;
  workloadSignature: string;
  allowKvQualityLoss: boolean;
  extendedThermalTest: boolean;
  completed: boolean;
  throttlingDetected: boolean;
}

export interface BenchResultsSummary {
  defaultsPpTps?: number | null;
  defaultsTgTps?: number | null;
  heuristicPpTps: number;
  heuristicTgTps: number;
  chosenPpTps: number;
  chosenTgTps: number;
  tgDeltaVsDefaultsPercent?: number | null;
  ppDeltaVsDefaultsPercent?: number | null;
  defaultsWereAlreadyBest: boolean;
  heuristicWasAlreadyBest: boolean;
}

export interface BenchReportV1 {
  schema: "speedia.bench_report.v1";
  schemaVersion: 1;
  speediaVersion: string;
  createdAtUtc: string;
  hardware: BenchHardwareSummary;
  model: BenchModelSummary;
  engine: BenchEngineSummary;
  workload: BenchWorkloadSummary;
  results: BenchResultsSummary;
  winningConfig: ShareableBenchConfig;
}

export interface BenchReportExportResponse {
  json: string;
  report: BenchReportV1;
  suggested_filename: string;
  warnings: string[];
}

export interface ImportedBenchReportPreview {
  report: BenchReportV1;
  model_hash_matches: boolean;
  hardware_hash_matches: boolean;
  adjustments: string[];
}

export interface TunerStartOptions {
  time_budget_secs?: number;
  time_budget_explicit?: boolean;
  allow_kv_quality_loss?: boolean;
  force_rerun?: boolean;
  resume?: boolean;
  extended_thermal_test?: boolean;
  seed_config?: ShareableBenchConfig | null;
  seed_label?: string | null;
}

export type TunerStateKind =
  | "idle"
  | "running"
  | "completed"
  | "cancelled"
  | "failed";

export interface TunerCheckpointOptions {
  goal: OptimizationGoal;
  time_budget_secs: number;
  allow_kv_quality_loss: boolean;
  extended_thermal_test: boolean;
}

export interface TunerCheckpointSummary {
  model_path: string;
  completed_trials: number;
  elapsed_secs: number;
  best_tg_tps: number | null;
  best_pp_tps: number | null;
  compatible: boolean;
  options: TunerCheckpointOptions;
}

export interface TunerRuntimeSnapshot {
  state: TunerStateKind;
  model_path: string | null;
  goal: OptimizationGoal | null;
  progress: TunerProgressEvent | null;
  report: TunerReport | null;
  cached_report_available: boolean;
  checkpoint: TunerCheckpointSummary | null;
  error: string | null;
}

export type ModelArchitectureKind =
  | { kind: "dense" }
  | { kind: "moe"; expert_count: number; expert_used_count: number | null };

export type MultipartStatus =
  | { status: "single_file" }
  | { status: "complete"; shards: number }
  | { status: "incomplete"; found: number; expected: number; missing: number };

export type EstimateUnavailableReason =
  | "unknown_ram_bandwidth"
  | "unknown_moe_active_experts"
  | "zero_model_size"
  | "dedicated_gpu_offload";

export type ModelPerformance =
  | {
      source: "measured";
      tg_tokens_per_sec: number;
      pp_tokens_per_sec: number;
      goal: OptimizationGoal;
      is_estimated?: boolean;
    }
  | {
      source: "measured_other_power_state";
      tg_tokens_per_sec: number;
      pp_tokens_per_sec: number;
      goal: OptimizationGoal;
      power_state: string;
    }
  | {
      source: "partial";
      tg_tokens_per_sec: number;
      pp_tokens_per_sec: number;
      goal: OptimizationGoal;
      steps_done: number;
      steps_total: number;
    }
  | {
      source: "estimated";
      tg_tokens_per_sec: number;
      effective_bandwidth_gbps: number;
      active_bytes_per_token: number;
      efficiency_factor: number;
    }
  | {
      source: "unavailable";
      reason_code: EstimateUnavailableReason;
      reason: string;
    };

export type FolderScanErrorCode =
  | "not_found"
  | "not_directory"
  | "permission_denied"
  | "symlink_rejected"
  | "invalid_path"
  | "read_failed";

export interface FolderScanError {
  folder: string;
  code: FolderScanErrorCode;
  message: string;
}

export interface ModelScanWarning {
  path: string;
  message: string;
}

export interface ModelEntry {
  path: string;
  folder: string;
  name: string;
  file_name: string;
  total_size_bytes: number;
  fast_hash: string;
  architecture: string;
  quantization: QuantizationType;
  quantization_label: string;
  parameter_label: string | null;
  architecture_kind: ModelArchitectureKind;
  max_context_tokens: number;
  fit_max_context_tokens: number;
  multipart: MultipartStatus;
  fit_status: FitStatus;
  fits: boolean;
  performance: ModelPerformance;
  modified_unix_secs: number;
}

export interface ModelScanResult {
  folders: string[];
  models: ModelEntry[];
  folder_errors: FolderScanError[];
  warnings: ModelScanWarning[];
  scanned_files: number;
  cancelled: boolean;
  timed_out: boolean;
  truncated_file_limit: boolean;
  scanned_at_unix_ms: number;
}

export type TelemetryUnavailableCode =
  | "engine_not_running"
  | "metrics_unsupported_by_build"
  | "metrics_not_exposed_by_ollama"
  | "metrics_endpoint_error"
  | "gpu_telemetry_unavailable"
  | "gpu_temperature_unavailable"
  | "system_temperature_unavailable"
  | "platform_unsupported";

export interface HardwareTelemetrySample {
  gpu_name: string | null;
  gpu_utilization_percent: Detected<number>;
  gpu_utilization_unavailable_code?: TelemetryUnavailableCode | null;
  gpu_vram_used_bytes: Detected<number>;
  gpu_vram_total_bytes: Detected<number>;
  gpu_vram_unavailable_code?: TelemetryUnavailableCode | null;
  gpu_temperature_celsius: Detected<number>;
  gpu_temperature_unavailable_code?: TelemetryUnavailableCode | null;
  system_temperature_celsius: Detected<number>;
  system_temperature_unavailable_code?: TelemetryUnavailableCode | null;
  gpu_source: string | null;
  temperature_source: string | null;
}

export interface TelemetrySample {
  timestamp_unix_ms: number;
  engine_status: EngineStatus;
  engine_pid: number | null;
  system_cpu_percent: Detected<number>;
  system_ram_used_bytes: Detected<number>;
  system_ram_total_bytes: Detected<number>;
  engine_cpu_percent: number | null;
  engine_ram_bytes: number | null;
  tokens_per_sec: Detected<number>;
  prompt_tokens_per_sec: Detected<number>;
  tokens_unavailable_code?: TelemetryUnavailableCode | null;
  requests_processing: number | null;
  hardware: HardwareTelemetrySample;
}

export interface TelemetrySnapshot {
  sampling_active: boolean;
  panel_visible: boolean;
  engine_active: boolean;
  web_clients?: number;
  sample_count: number;
  history: TelemetrySample[];
  latest: TelemetrySample | null;
}
