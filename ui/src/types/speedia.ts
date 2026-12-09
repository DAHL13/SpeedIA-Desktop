export type Detected<T> =
  | { status: "known"; value: T }
  | { status: "unknown"; reason: string };

export type GpuKind = "integrated" | "dedicated" | "unknown";
export type GpuSource = "engine" | "system" | "merged";
export type PowerState = "ac" | "battery";
export type KvCacheType = "f16" | "q8_0" | "q4_0";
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

export interface HardwareFingerprint {
  schema: string;
  cpu: CpuInfo;
  ram: RamInfo;
  gpus: GpuInfo[];
  gpu_detection_note: string | null;
  os: OsInfo;
  power: Detected<PowerState>;
}

export interface GgufMetadata {
  version: number;
  tensor_count: number;
  metadata_kv_count: number;
  architecture: string;
  name: string | null;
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
}

export interface ModelInfo {
  schema: string;
  path: string;
  file_size_bytes: number;
  fast_hash: string;
  metadata: GgufMetadata;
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
