//! Pure memory planner and engine validation helpers for GGUF models.

use serde::{Deserialize, Serialize};

use crate::OptimizationGoal;
use crate::gguf::{GgufMetadata, ModelInfo};
use crate::hardware::{GpuInfo, HardwareFingerprint};

/// Versioned schema identifier for [`MemoryPlan`] outputs.
pub const PLAN_SCHEMA_V1: &str = "speedia.plan.v1";

const GIB: u64 = 1024 * 1024 * 1024;
const MIB: u64 = 1024 * 1024;
const MIN_OS_RESERVE_BYTES: u64 = 2 * GIB;
const MIN_FREE_RAM_CUSHION_BYTES: u64 = 512 * MIB;
const MIN_HOST_PROCESS_RAM_BYTES: u64 = 256 * MIB;
const MIN_RAM_COMPUTE_BUFFER_BYTES: u64 = 512 * MIB;
const MAX_RAM_COMPUTE_BUFFER_BYTES: u64 = 1024 * MIB;
const MIN_VRAM_COMPUTE_BUFFER_BYTES: u64 = 256 * MIB;
const MAX_VRAM_COMPUTE_BUFFER_BYTES: u64 = 1024 * MIB;
const DEFAULT_CONTEXT_CAP: u32 = 4096;
const MIN_USEFUL_CONTEXT: u32 = 512;

/// KV cache precision supported by `llama.cpp` (`--cache-type-k` / `--cache-type-v`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KvCacheType {
    #[default]
    F16,
    Q8_0,
    Q4_0,
}

impl KvCacheType {
    /// Bytes per KV element as specified in Stage 1 section 6.2.
    pub fn bytes_per_element(self) -> f64 {
        match self {
            Self::F16 => 2.0,
            Self::Q8_0 => 1.0625,
            Self::Q4_0 => 0.5625,
        }
    }

    /// CLI flag value expected by `llama.cpp`.
    pub fn llama_flag_value(self) -> &'static str {
        match self {
            Self::F16 => "f16",
            Self::Q8_0 => "q8_0",
            Self::Q4_0 => "q4_0",
        }
    }
}

/// Planning inputs controlling target context, KV quantization, and goal.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PlanRequest {
    pub target_ctx: Option<u32>,
    pub kv_cache_type: KvCacheType,
    pub goal: Option<OptimizationGoal>,
}

/// Overall fit verdict produced by [`plan_memory`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FitStatus {
    Fits,
    FitsTight,
    DoesNotFit,
}

/// RAM budget and consumption breakdown in bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RamBreakdown {
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub budget_bytes: u64,
    pub os_reserve_bytes: u64,
    pub model_weights_bytes: u64,
    pub kv_cache_bytes: u64,
    pub compute_buffers_bytes: u64,
    pub required_bytes: u64,
    pub fits: bool,
}

/// Dedicated GPU VRAM budget and consumption breakdown in bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VramBreakdown {
    pub gpu_name: String,
    pub total_vram_bytes: u64,
    pub usable_vram_bytes: u64,
    pub budget_bytes: u64,
    pub layers_offloaded: u32,
    pub total_layers: u32,
    pub model_weights_bytes: u64,
    pub kv_cache_bytes: u64,
    pub compute_buffers_bytes: u64,
    pub required_bytes: u64,
    pub fits: bool,
}

/// Non-benchmarked memory safety recommendations (section 5.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanRecommendations {
    pub suggested_mmap: bool,
    pub suggested_mlock: bool,
    pub suggested_gpu_layers: Option<u32>,
    pub suggested_cpu_moe: bool,
}

/// Category of actionable remediation when a configuration is tight or does not fit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlternativeKind {
    LowerContext,
    QuantizedKvCache,
    CpuGpuSplit,
    MoeExpertOffload,
    LowerQuantization,
}

/// A ranked alternative configuration evaluated by [`plan_memory`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanAlternative {
    pub kind: AlternativeKind,
    pub label: String,
    pub fits: bool,
    pub target_ctx: u32,
    pub kv_cache_type: KvCacheType,
    pub gpu_layers: Option<u32>,
    pub cpu_moe: bool,
    pub quantization: String,
    pub estimated_ram_required_bytes: u64,
    pub estimated_vram_required_bytes: Option<u64>,
}

/// Machine-readable warning codes for localized UI presentation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanWarningCode {
    KvEstimateIsUpperBound,
    SlidingWindowReducesActualKv,
    IntegratedGpuSharedMemory,
    AvailableRamUnknownFallback,
    SplitModelIncomplete,
    TightMemoryHeadroom,
    DoesNotFit,
}

/// Structured warning emitted alongside a [`MemoryPlan`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanWarning {
    pub code: PlanWarningCode,
    pub message: String,
}

/// Complete memory fit analysis for a model + hardware pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryPlan {
    pub schema: String,
    pub fits: bool,
    pub status: FitStatus,
    pub target_ctx: u32,
    pub max_context_tokens: u32,
    pub kv_cache_type: KvCacheType,
    pub kv_is_upper_bound: bool,
    pub ram: RamBreakdown,
    pub vram: Option<VramBreakdown>,
    pub recommendations: PlanRecommendations,
    pub alternatives: Vec<PlanAlternative>,
    pub warnings: Vec<PlanWarning>,
}

/// Result of comparing predicted KV bytes against `llama.cpp` runtime logs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KvValidationComparison {
    pub estimated_bytes: u64,
    pub reported_bytes: u64,
    pub delta_bytes: i64,
    pub delta_percent: f64,
    pub within_tolerance: bool,
}

/// Parsed summary from `llama-fit-params` or `--fit` output for contrast validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineFitContrast {
    pub gpu_layers: Option<u32>,
    pub context_size: Option<u32>,
    pub raw_summary: String,
}

/// Estimates KV cache bytes (`2 * n_layer * n_ctx * n_head_kv * head_dim * bytes_per_element`).
pub fn estimate_kv_cache_bytes(meta: &GgufMetadata, n_ctx: u32, kv_type: KvCacheType) -> u64 {
    if n_ctx == 0 || meta.n_layer == 0 || meta.n_head_kv == 0 {
        return 0;
    }
    let head_dims = u64::from(meta.head_dim_k()) + u64::from(meta.head_dim_v());
    let elements = u64::from(meta.n_layer)
        .saturating_mul(u64::from(n_ctx))
        .saturating_mul(u64::from(meta.n_head_kv))
        .saturating_mul(head_dims);
    let raw = (elements as f64) * kv_type.bytes_per_element();
    if raw <= 0.0 { 0 } else { raw.ceil() as u64 }
}

/// Computes OS memory reserve: `max(2 GiB, 15% of total RAM)`.
pub fn estimate_os_reserve_bytes(ram_total_bytes: u64) -> u64 {
    let pct = ((ram_total_bytes as f64) * 0.15).floor() as u64;
    MIN_OS_RESERVE_BYTES.max(pct)
}

/// Computes RAM compute buffers (`~10%` of active RAM model+KV footprint, clamped to `0.5–1 GiB`).
pub fn estimate_compute_buffer_bytes(active_weights_bytes: u64, kv_bytes: u64) -> u64 {
    let base = active_weights_bytes.saturating_add(kv_bytes);
    if base == 0 {
        return 0;
    }
    let ten_pct = ((base as f64) * 0.10).round() as u64;
    ten_pct.clamp(MIN_RAM_COMPUTE_BUFFER_BYTES, MAX_RAM_COMPUTE_BUFFER_BYTES)
}

fn estimate_vram_compute_buffer_bytes(gpu_weights_bytes: u64, gpu_kv_bytes: u64) -> u64 {
    let base = gpu_weights_bytes.saturating_add(gpu_kv_bytes);
    if base == 0 {
        return 0;
    }
    let ten_pct = ((base as f64) * 0.10).round() as u64;
    ten_pct.clamp(MIN_VRAM_COMPUTE_BUFFER_BYTES, MAX_VRAM_COMPUTE_BUFFER_BYTES)
}

/// Computes a full [`MemoryPlan`] for `model` on `hardware` using the Stage 1 formulas.
pub fn plan_memory(
    hardware: &HardwareFingerprint,
    model: &ModelInfo,
    request: &PlanRequest,
) -> MemoryPlan {
    plan_memory_with_overrides(hardware, model, request, None, None)
}

/// Computes OS reserve and safe RAM budget using the planner rules.
///
/// Returns `(os_reserve_bytes, ram_budget_bytes)`.
pub fn compute_ram_budget_bytes(total_ram: u64, available_ram: u64) -> (u64, u64) {
    let os_reserve = estimate_os_reserve_bytes(total_ram);
    let available_cap = ((available_ram as f64) * 0.90).floor() as u64;
    let available_with_floor = available_ram.saturating_sub(MIN_FREE_RAM_CUSHION_BYTES);
    let ram_budget = if total_ram > 0 {
        available_cap
            .min(available_with_floor)
            .min(total_ram.saturating_sub(os_reserve))
    } else {
        available_cap.min(available_with_floor)
    };
    (os_reserve, ram_budget)
}

/// Availability status for hardware-based file-size guidance (Decision D37).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelSizeRecommendationStatus {
    Recommended,
    InsufficientMemory,
    Unknown,
}

/// Reason why a file-size recommendation range could not be produced without guessing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelSizeUnknownReason {
    MemoryUnknown,
    InsufficientFreeMemory,
}

/// Deterministic, hardware-based model file-size recommendation (Decision D37).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSizeRecommendation {
    pub status: ModelSizeRecommendationStatus,
    pub reason: Option<ModelSizeUnknownReason>,
    pub recommended_min_bytes: Option<u64>,
    pub recommended_max_bytes: Option<u64>,
    pub tight_max_bytes: Option<u64>,
    pub max_with_ram_offload_bytes: Option<u64>,
    pub ram_budget_bytes: Option<u64>,
    pub vram_budget_bytes: Option<u64>,
    pub reference_kv_bytes: u64,
    pub reference_context_tokens: u32,
    pub has_dedicated_gpu: bool,
    pub integrated_gpu_shared_memory: bool,
}

/// Coarse fit verdict estimated strictly from a model's file size (Decision D36).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SizeFitEstimate {
    #[default]
    Unknown,
    Fits,
    FitsTight,
    DoesNotFit,
}

fn reference_kv_metadata() -> GgufMetadata {
    GgufMetadata {
        version: 3,
        tensor_count: 0,
        metadata_kv_count: 0,
        architecture: "reference".to_owned(),
        name: None,
        size_label: None,
        general_type: None,
        file_type: None,
        quantization: crate::gguf::QuantizationType::Unknown { file_type: None },
        quantization_version: None,
        n_layer: 32,
        n_embd: 4096,
        n_head: 32,
        n_head_kv: 8,
        key_length: Some(128),
        value_length: Some(128),
        context_length: DEFAULT_CONTEXT_CAP,
        sliding_window: None,
        expert_count: None,
        expert_used_count: None,
        split_count: None,
        split_no: None,
    }
}

fn max_model_file_bytes_for_pool(pool_budget: u64, kv_bytes: u64, is_vram: bool) -> u64 {
    let fits_weights = |w: u64| {
        let compute = if is_vram {
            estimate_vram_compute_buffer_bytes(w, kv_bytes)
        } else {
            estimate_compute_buffer_bytes(w, kv_bytes)
        };
        w.saturating_add(kv_bytes).saturating_add(compute) <= pool_budget
    };
    if !fits_weights(1) {
        return 0;
    }
    let mut lo = 1_u64;
    let mut hi = pool_budget;
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        if fits_weights(mid) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    lo
}

fn round_down_256mib(bytes: u64) -> u64 {
    const STEP: u64 = 256 * MIB;
    (bytes / STEP) * STEP
}

fn comfortable_min_for_max(max_bytes: u64) -> u64 {
    if max_bytes >= GIB {
        round_down_256mib(((max_bytes as f64) * 0.40) as u64)
            .max(512 * MIB)
            .min(max_bytes)
    } else if max_bytes >= 512 * MIB {
        512 * MIB
    } else {
        max_bytes / 2
    }
}

/// Recommends a safe model file-size range deterministically from hardware readings using
/// the same OS reserve, RAM/VRAM budget, KV cache, and compute buffer formulas as [`plan_memory`].
///
/// Never invents a range when total or available RAM is unknown, and never suggests estimated
/// speeds when a dedicated GPU is present (Decision D37).
pub fn recommend_model_size(hardware: &HardwareFingerprint) -> ModelSizeRecommendation {
    let ref_meta = reference_kv_metadata();
    let reference_kv_bytes =
        estimate_kv_cache_bytes(&ref_meta, DEFAULT_CONTEXT_CAP, KvCacheType::F16);
    let dedicated_gpu = select_dedicated_gpu(hardware);
    let has_dedicated_gpu = dedicated_gpu.is_some();
    let integrated_gpu_shared_memory =
        !has_dedicated_gpu && hardware.best_integrated_gpu().is_some();

    let (Some(&total_ram), Some(&available_ram)) = (
        hardware.ram.total_bytes.as_option(),
        hardware.ram.available_bytes.as_option(),
    ) else {
        return ModelSizeRecommendation {
            status: ModelSizeRecommendationStatus::Unknown,
            reason: Some(ModelSizeUnknownReason::MemoryUnknown),
            recommended_min_bytes: None,
            recommended_max_bytes: None,
            tight_max_bytes: None,
            max_with_ram_offload_bytes: None,
            ram_budget_bytes: None,
            vram_budget_bytes: dedicated_gpu.as_ref().map(|g| g.vram_budget_bytes),
            reference_kv_bytes,
            reference_context_tokens: DEFAULT_CONTEXT_CAP,
            has_dedicated_gpu,
            integrated_gpu_shared_memory,
        };
    };

    if total_ram == 0 {
        return ModelSizeRecommendation {
            status: ModelSizeRecommendationStatus::Unknown,
            reason: Some(ModelSizeUnknownReason::MemoryUnknown),
            recommended_min_bytes: None,
            recommended_max_bytes: None,
            tight_max_bytes: None,
            max_with_ram_offload_bytes: None,
            ram_budget_bytes: None,
            vram_budget_bytes: dedicated_gpu.as_ref().map(|g| g.vram_budget_bytes),
            reference_kv_bytes,
            reference_context_tokens: DEFAULT_CONTEXT_CAP,
            has_dedicated_gpu,
            integrated_gpu_shared_memory,
        };
    }

    let (_os_reserve, ram_budget) = compute_ram_budget_bytes(total_ram, available_ram);
    // Stay strictly under the 80% FitsTight threshold so models in range return FitStatus::Fits.
    let comfortable_ram = ((ram_budget as f64) * 0.78).floor() as u64;
    let ram_comfort = max_model_file_bytes_for_pool(comfortable_ram, reference_kv_bytes, false);
    let ram_tight = max_model_file_bytes_for_pool(ram_budget, reference_kv_bytes, false);

    if let Some(pool) = dedicated_gpu.as_ref() {
        let comfortable_vram = ((pool.vram_budget_bytes as f64) * 0.78).floor() as u64;
        let gpu_comfort = max_model_file_bytes_for_pool(comfortable_vram, reference_kv_bytes, true);
        let gpu_tight =
            max_model_file_bytes_for_pool(pool.vram_budget_bytes, reference_kv_bytes, true);

        let (rec_max, tight_max, max_offload) = if gpu_comfort > 0 {
            let split_comfort = gpu_comfort.saturating_add(ram_comfort);
            (
                gpu_comfort,
                gpu_tight,
                (split_comfort > gpu_comfort).then_some(split_comfort),
            )
        } else {
            (ram_comfort, ram_tight, None)
        };

        if rec_max == 0 {
            return ModelSizeRecommendation {
                status: ModelSizeRecommendationStatus::InsufficientMemory,
                reason: Some(ModelSizeUnknownReason::InsufficientFreeMemory),
                recommended_min_bytes: None,
                recommended_max_bytes: None,
                tight_max_bytes: None,
                max_with_ram_offload_bytes: None,
                ram_budget_bytes: Some(ram_budget),
                vram_budget_bytes: Some(pool.vram_budget_bytes),
                reference_kv_bytes,
                reference_context_tokens: DEFAULT_CONTEXT_CAP,
                has_dedicated_gpu,
                integrated_gpu_shared_memory,
            };
        }

        return ModelSizeRecommendation {
            status: ModelSizeRecommendationStatus::Recommended,
            reason: None,
            recommended_min_bytes: Some(comfortable_min_for_max(rec_max)),
            recommended_max_bytes: Some(rec_max),
            tight_max_bytes: Some(tight_max),
            max_with_ram_offload_bytes: max_offload,
            ram_budget_bytes: Some(ram_budget),
            vram_budget_bytes: Some(pool.vram_budget_bytes),
            reference_kv_bytes,
            reference_context_tokens: DEFAULT_CONTEXT_CAP,
            has_dedicated_gpu,
            integrated_gpu_shared_memory,
        };
    }

    if ram_comfort == 0 {
        return ModelSizeRecommendation {
            status: ModelSizeRecommendationStatus::InsufficientMemory,
            reason: Some(ModelSizeUnknownReason::InsufficientFreeMemory),
            recommended_min_bytes: None,
            recommended_max_bytes: None,
            tight_max_bytes: None,
            max_with_ram_offload_bytes: None,
            ram_budget_bytes: Some(ram_budget),
            vram_budget_bytes: None,
            reference_kv_bytes,
            reference_context_tokens: DEFAULT_CONTEXT_CAP,
            has_dedicated_gpu,
            integrated_gpu_shared_memory,
        };
    }

    ModelSizeRecommendation {
        status: ModelSizeRecommendationStatus::Recommended,
        reason: None,
        recommended_min_bytes: Some(comfortable_min_for_max(ram_comfort)),
        recommended_max_bytes: Some(ram_comfort),
        tight_max_bytes: Some(ram_tight),
        max_with_ram_offload_bytes: None,
        ram_budget_bytes: Some(ram_budget),
        vram_budget_bytes: None,
        reference_kv_bytes,
        reference_context_tokens: DEFAULT_CONTEXT_CAP,
        has_dedicated_gpu,
        integrated_gpu_shared_memory,
    }
}

/// Estimates coarse fit from a model's file size alone (used for Ollama models, Decision D36).
///
/// Always returns [`SizeFitEstimate::Unknown`] when file size or RAM capacity is unavailable;
/// never claims a model fits without known measurements.
pub fn estimate_fit_by_file_size(
    hardware: &HardwareFingerprint,
    file_size_bytes: Option<u64>,
) -> SizeFitEstimate {
    let Some(size_bytes) = file_size_bytes.filter(|&s| s > 0) else {
        return SizeFitEstimate::Unknown;
    };
    let (Some(&total_ram), Some(&available_ram)) = (
        hardware.ram.total_bytes.as_option(),
        hardware.ram.available_bytes.as_option(),
    ) else {
        return SizeFitEstimate::Unknown;
    };
    if total_ram == 0 {
        return SizeFitEstimate::Unknown;
    }

    let ref_meta = reference_kv_metadata();
    let ref_kv = estimate_kv_cache_bytes(&ref_meta, DEFAULT_CONTEXT_CAP, KvCacheType::F16);
    let (_os_reserve, ram_budget) = compute_ram_budget_bytes(total_ram, available_ram);
    let comfortable_ram = ((ram_budget as f64) * 0.78).floor() as u64;
    let ram_comfort = max_model_file_bytes_for_pool(comfortable_ram, ref_kv, false);
    let ram_tight = max_model_file_bytes_for_pool(ram_budget, ref_kv, false);

    let (comfort_limit, tight_limit) = if let Some(pool) = select_dedicated_gpu(hardware) {
        let comfortable_vram = ((pool.vram_budget_bytes as f64) * 0.78).floor() as u64;
        let gpu_comfort = max_model_file_bytes_for_pool(comfortable_vram, ref_kv, true);
        let gpu_tight = max_model_file_bytes_for_pool(pool.vram_budget_bytes, ref_kv, true);
        (
            gpu_comfort.saturating_add(ram_comfort),
            gpu_tight.saturating_add(ram_tight),
        )
    } else {
        (ram_comfort, ram_tight)
    };

    if tight_limit == 0 {
        SizeFitEstimate::DoesNotFit
    } else if size_bytes <= comfort_limit {
        SizeFitEstimate::Fits
    } else if size_bytes <= tight_limit {
        SizeFitEstimate::FitsTight
    } else {
        SizeFitEstimate::DoesNotFit
    }
}

/// Computes a [`MemoryPlan`] with optional explicit `forced_gpu_layers` and `forced_cpu_moe`
/// overrides (used by the autotuner to re-evaluate RAM headroom after OOM layer backoff).
pub fn plan_memory_with_overrides(
    hardware: &HardwareFingerprint,
    model: &ModelInfo,
    request: &PlanRequest,
    forced_gpu_layers: Option<u32>,
    forced_cpu_moe: Option<bool>,
) -> MemoryPlan {
    let target_ctx = resolve_target_context(&model.metadata, request);
    let total_ram = hardware.ram.total_bytes.as_option().copied().unwrap_or(0);
    let (available_ram, available_ram_missing) = match hardware.ram.available_bytes.as_option() {
        Some(&avail) => (avail, false),
        None => (total_ram / 2, true),
    };

    let (os_reserve, ram_budget) = compute_ram_budget_bytes(total_ram, available_ram);

    let dedicated_gpu = select_dedicated_gpu(hardware);
    let eval = evaluate_configuration(
        model.file_size_bytes,
        &model.metadata,
        target_ctx,
        request.kv_cache_type,
        total_ram,
        available_ram,
        os_reserve,
        ram_budget,
        dedicated_gpu.as_ref(),
        forced_gpu_layers,
        forced_cpu_moe.unwrap_or(false),
    );

    let base_max_context_tokens = find_max_context(
        model.file_size_bytes,
        &model.metadata,
        request.kv_cache_type,
        total_ram,
        available_ram,
        os_reserve,
        ram_budget,
        dedicated_gpu.as_ref(),
        forced_cpu_moe.unwrap_or(false),
    );

    let fits = eval.ram.fits && eval.vram.as_ref().is_none_or(|v| v.fits);
    let status = classify_fit_status(fits, &eval.ram, eval.vram.as_ref());

    let candidate_cpu_moe = model.metadata.is_moe()
        && dedicated_gpu.is_some()
        && eval
            .vram
            .as_ref()
            .is_some_and(|v| v.layers_offloaded < v.total_layers);

    let (suggested_cpu_moe, suggested_gpu_layers, max_context_tokens, effective_ram_required) =
        match forced_cpu_moe {
            Some(forced) => (
                forced,
                eval.recommended_ngl,
                base_max_context_tokens,
                eval.ram.required_bytes,
            ),
            None if candidate_cpu_moe => {
                let moe_eval = evaluate_configuration(
                    model.file_size_bytes,
                    &model.metadata,
                    target_ctx,
                    request.kv_cache_type,
                    total_ram,
                    available_ram,
                    os_reserve,
                    ram_budget,
                    dedicated_gpu.as_ref(),
                    forced_gpu_layers,
                    true,
                );
                if moe_eval.ram.fits {
                    let moe_max_ctx = find_max_context(
                        model.file_size_bytes,
                        &model.metadata,
                        request.kv_cache_type,
                        total_ram,
                        available_ram,
                        os_reserve,
                        ram_budget,
                        dedicated_gpu.as_ref(),
                        true,
                    );
                    (
                        true,
                        moe_eval.recommended_ngl,
                        base_max_context_tokens.max(moe_max_ctx),
                        moe_eval.ram.required_bytes,
                    )
                } else {
                    (
                        false,
                        eval.recommended_ngl,
                        base_max_context_tokens,
                        eval.ram.required_bytes,
                    )
                }
            }
            None => (
                false,
                eval.recommended_ngl,
                base_max_context_tokens,
                eval.ram.required_bytes,
            ),
        };

    let recommendations = PlanRecommendations {
        suggested_mmap: true,
        suggested_mlock: fits
            && status == FitStatus::Fits
            && effective_ram_required <= ((available_ram as f64) * 0.70).floor() as u64,
        suggested_gpu_layers,
        suggested_cpu_moe,
    };

    let alternatives = build_alternatives(
        model,
        target_ctx,
        request.kv_cache_type,
        max_context_tokens,
        fits,
        &eval,
        total_ram,
        available_ram,
        os_reserve,
        ram_budget,
        dedicated_gpu.as_ref(),
    );

    let mut warnings = vec![PlanWarning {
        code: PlanWarningCode::KvEstimateIsUpperBound,
        message: "KV cache estimate is an upper bound before engine-specific memory optimizations."
            .to_owned(),
    }];

    if model.metadata.has_sliding_window() {
        warnings.push(PlanWarning {
            code: PlanWarningCode::SlidingWindowReducesActualKv,
            message: format!(
                "Model uses sliding window attention ({}); actual KV usage can be lower.",
                model.metadata.sliding_window.unwrap_or(0)
            ),
        });
    }
    if dedicated_gpu.is_none() && hardware.best_integrated_gpu().is_some() {
        warnings.push(PlanWarning {
            code: PlanWarningCode::IntegratedGpuSharedMemory,
            message: "Integrated GPU shares system RAM; unified memory capacity governs total fit."
                .to_owned(),
        });
    }
    if available_ram_missing {
        warnings.push(PlanWarning {
            code: PlanWarningCode::AvailableRamUnknownFallback,
            message:
                "Available RAM was unknown; conservatively assumed 50% of total RAM is available."
                    .to_owned(),
        });
    }
    if let Some(expected_splits) = model.metadata.split_count.filter(|&c| c > 1)
        && model.split_files_missing.is_some_and(|m| m > 0)
    {
        let found = model.split_files_found.unwrap_or(1);
        warnings.push(PlanWarning {
            code: PlanWarningCode::SplitModelIncomplete,
            message: format!(
                "Split GGUF model declares {expected_splits} shards, but only {found} could be summed on disk; memory estimate may undercount weights."
            ),
        });
    }
    if status == FitStatus::FitsTight {
        warnings.push(PlanWarning {
            code: PlanWarningCode::TightMemoryHeadroom,
            message: "Configuration fits with tight headroom (>80% of safe budget).".to_owned(),
        });
    } else if !fits {
        warnings.push(PlanWarning {
            code: PlanWarningCode::DoesNotFit,
            message:
                "Estimated memory exceeds 90% of available memory; review ranked alternatives."
                    .to_owned(),
        });
    }

    MemoryPlan {
        schema: PLAN_SCHEMA_V1.to_owned(),
        fits,
        status,
        target_ctx,
        max_context_tokens,
        kv_cache_type: request.kv_cache_type,
        kv_is_upper_bound: true,
        ram: eval.ram,
        vram: eval.vram,
        recommendations,
        alternatives,
        warnings,
    }
}

fn resolve_target_context(meta: &GgufMetadata, request: &PlanRequest) -> u32 {
    if let Some(ctx) = request.target_ctx {
        return ctx.max(1).min(meta.context_length.max(1));
    }
    match request.goal {
        Some(OptimizationGoal::LongContext) => meta.context_length.min(16384),
        Some(OptimizationGoal::Lightweight) => meta.context_length.min(2048),
        Some(OptimizationGoal::Fast) | None => meta
            .context_length
            .min(DEFAULT_CONTEXT_CAP)
            .max(MIN_USEFUL_CONTEXT.min(meta.context_length)),
    }
}

#[derive(Debug, Clone)]
struct DedicatedGpuPool<'a> {
    gpu: &'a GpuInfo,
    usable_vram_bytes: u64,
    total_vram_bytes: u64,
    vram_budget_bytes: u64,
}

fn select_dedicated_gpu(hardware: &HardwareFingerprint) -> Option<DedicatedGpuPool<'_>> {
    let gpu = hardware.best_dedicated_gpu()?;
    let total_vram = gpu
        .vram_total_bytes
        .as_option()
        .copied()
        .or_else(|| gpu.vram_free_bytes.as_option().copied())?;
    let usable_vram = gpu
        .vram_free_bytes
        .as_option()
        .copied()
        .unwrap_or(total_vram);
    if usable_vram == 0 {
        return None;
    }
    let budget = ((usable_vram as f64) * 0.90).floor() as u64;
    Some(DedicatedGpuPool {
        gpu,
        usable_vram_bytes: usable_vram,
        total_vram_bytes: total_vram,
        vram_budget_bytes: budget,
    })
}

struct EvalOutput {
    ram: RamBreakdown,
    vram: Option<VramBreakdown>,
    recommended_ngl: Option<u32>,
}

/// Estimates the fraction of MoE model weights that remain non-expert (attention,
/// norms, embeddings, output head, and shared layers) and therefore stay on GPU
/// under `--cpu-moe`.
fn moe_non_expert_weight_fraction(meta: &GgufMetadata) -> f64 {
    let experts = meta.expert_count.unwrap_or(8).max(2) as f64;
    (1.0 / (1.0 + 0.65 * experts)).clamp(0.04, 0.35)
}

#[allow(clippy::too_many_arguments)]
fn evaluate_configuration(
    model_size_bytes: u64,
    meta: &GgufMetadata,
    n_ctx: u32,
    kv_type: KvCacheType,
    total_ram: u64,
    available_ram: u64,
    os_reserve: u64,
    ram_budget: u64,
    dedicated_gpu: Option<&DedicatedGpuPool<'_>>,
    forced_gpu_layers: Option<u32>,
    cpu_moe_offload: bool,
) -> EvalOutput {
    let total_kv = estimate_kv_cache_bytes(meta, n_ctx, kv_type);
    let n_layers = meta.n_layer.max(1);
    let max_ngl = n_layers.saturating_add(1);

    let (ram_weights, ram_kv, vram, recommended_ngl) = if let Some(pool) = dedicated_gpu {
        let effective_gpu_weights_pool = if cpu_moe_offload && meta.is_moe() {
            let non_expert_fraction = moe_non_expert_weight_fraction(meta);
            ((model_size_bytes as f64) * non_expert_fraction).round() as u64
        } else {
            model_size_bytes
        };
        let cpu_moe_ram_weights = if cpu_moe_offload && meta.is_moe() {
            model_size_bytes.saturating_sub(effective_gpu_weights_pool)
        } else {
            0
        };

        let ngl = match forced_gpu_layers {
            Some(l) => l.min(max_ngl),
            None => max_fitting_gpu_layers(
                effective_gpu_weights_pool,
                total_kv,
                n_layers,
                pool.vram_budget_bytes,
            ),
        };
        let layers_offloaded = ngl.min(n_layers);

        let gpu_weights = split_layer_bytes(effective_gpu_weights_pool, ngl, n_layers);
        let gpu_kv = split_layer_kv_bytes(total_kv, ngl, n_layers);
        let vram_compute = estimate_vram_compute_buffer_bytes(gpu_weights, gpu_kv);
        let vram_required = gpu_weights
            .saturating_add(gpu_kv)
            .saturating_add(vram_compute);
        let vram_fits = vram_required <= pool.vram_budget_bytes;

        let rem_weights = effective_gpu_weights_pool
            .saturating_sub(gpu_weights)
            .saturating_add(cpu_moe_ram_weights);
        let rem_kv = total_kv.saturating_sub(gpu_kv);

        let vram_breakdown = VramBreakdown {
            gpu_name: pool.gpu.name.clone(),
            total_vram_bytes: pool.total_vram_bytes,
            usable_vram_bytes: pool.usable_vram_bytes,
            budget_bytes: pool.vram_budget_bytes,
            layers_offloaded,
            total_layers: n_layers,
            model_weights_bytes: gpu_weights,
            kv_cache_bytes: gpu_kv,
            compute_buffers_bytes: vram_compute,
            required_bytes: vram_required,
            fits: vram_fits,
        };

        (
            rem_weights,
            rem_kv,
            Some(vram_breakdown),
            Some(ngl.min(999)),
        )
    } else {
        (model_size_bytes, total_kv, None, None)
    };

    let ram_compute = if ram_weights == 0 && ram_kv == 0 {
        if model_size_bytes > 0 {
            MIN_HOST_PROCESS_RAM_BYTES
        } else {
            0
        }
    } else {
        estimate_compute_buffer_bytes(ram_weights, ram_kv)
    };
    let ram_required = ram_weights
        .saturating_add(ram_kv)
        .saturating_add(ram_compute);
    let ram_fits = ram_required <= ram_budget;

    let ram = RamBreakdown {
        total_bytes: total_ram,
        available_bytes: available_ram,
        budget_bytes: ram_budget,
        os_reserve_bytes: os_reserve,
        model_weights_bytes: ram_weights,
        kv_cache_bytes: ram_kv,
        compute_buffers_bytes: ram_compute,
        required_bytes: ram_required,
        fits: ram_fits,
    };

    EvalOutput {
        ram,
        vram,
        recommended_ngl,
    }
}

fn split_layer_bytes(total_bytes: u64, ngl: u32, n_layers: u32) -> u64 {
    // In llama.cpp, `n_layers` offloads all transformer blocks while leaving the output/lm_head
    // layer in RAM; `n_layers + 1` (or higher) offloads 100% of weights including output tensors.
    let total_units = u64::from(n_layers).saturating_add(1);
    if ngl == 0 {
        0
    } else if u64::from(ngl) >= total_units {
        total_bytes
    } else {
        ((total_bytes as u128 * u128::from(ngl)) / u128::from(total_units)) as u64
    }
}

fn split_layer_kv_bytes(total_kv: u64, ngl: u32, n_layers: u32) -> u64 {
    if ngl == 0 {
        0
    } else if ngl >= n_layers {
        total_kv
    } else {
        ((total_kv as u128 * u128::from(ngl)) / u128::from(n_layers)) as u64
    }
}

fn max_fitting_gpu_layers(
    gpu_weight_pool: u64,
    total_kv: u64,
    n_layers: u32,
    vram_budget: u64,
) -> u32 {
    let max_ngl = n_layers.saturating_add(1);
    let fits_layers = |ngl: u32| -> bool {
        let w = split_layer_bytes(gpu_weight_pool, ngl, n_layers);
        let kv = split_layer_kv_bytes(total_kv, ngl, n_layers);
        let buf = estimate_vram_compute_buffer_bytes(w, kv);
        w.saturating_add(kv).saturating_add(buf) <= vram_budget
    };

    if n_layers == 0 || !fits_layers(1) {
        return 0;
    }
    if fits_layers(max_ngl) {
        return max_ngl;
    }

    let mut lo = 1_u32;
    let mut hi = max_ngl;
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        if fits_layers(mid) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    lo
}

#[allow(clippy::too_many_arguments)]
fn find_max_context(
    model_size_bytes: u64,
    meta: &GgufMetadata,
    kv_type: KvCacheType,
    total_ram: u64,
    available_ram: u64,
    os_reserve: u64,
    ram_budget: u64,
    dedicated_gpu: Option<&DedicatedGpuPool<'_>>,
    cpu_moe_offload: bool,
) -> u32 {
    let max_possible = meta.context_length.max(1);
    let check = |ctx: u32| -> bool {
        let out = evaluate_configuration(
            model_size_bytes,
            meta,
            ctx,
            kv_type,
            total_ram,
            available_ram,
            os_reserve,
            ram_budget,
            dedicated_gpu,
            None,
            cpu_moe_offload,
        );
        out.ram.fits && out.vram.as_ref().is_none_or(|v| v.fits)
    };

    if !check(1) {
        return 0;
    }
    if check(max_possible) {
        return max_possible;
    }

    let mut lo = 1_u32;
    let mut hi = max_possible;
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        if check(mid) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    lo
}

fn classify_fit_status(fits: bool, ram: &RamBreakdown, vram: Option<&VramBreakdown>) -> FitStatus {
    if !fits {
        return FitStatus::DoesNotFit;
    }
    let ram_tight = ram.budget_bytes > 0
        && ram.required_bytes >= ((ram.budget_bytes as f64) * 0.80).floor() as u64;
    let vram_tight = vram.is_some_and(|v| {
        v.budget_bytes > 0 && v.required_bytes >= ((v.budget_bytes as f64) * 0.80).floor() as u64
    });
    if ram_tight || vram_tight {
        FitStatus::FitsTight
    } else {
        FitStatus::Fits
    }
}

#[allow(clippy::too_many_arguments)]
fn build_alternatives(
    model: &ModelInfo,
    target_ctx: u32,
    kv_type: KvCacheType,
    max_context_tokens: u32,
    current_fits: bool,
    current_eval: &EvalOutput,
    total_ram: u64,
    available_ram: u64,
    os_reserve: u64,
    ram_budget: u64,
    dedicated_gpu: Option<&DedicatedGpuPool<'_>>,
) -> Vec<PlanAlternative> {
    let mut alts = Vec::new();
    let current_quant = model.metadata.quantization.display_name();

    // 1. Lower context alternative
    if !current_fits && max_context_tokens >= MIN_USEFUL_CONTEXT && max_context_tokens < target_ctx
    {
        // Snap down to a clean power-of-two/multiple-of-512 step when reasonable.
        let snapped = (max_context_tokens / 512) * 512;
        let alt_ctx = snapped.max(MIN_USEFUL_CONTEXT);
        let out = evaluate_configuration(
            model.file_size_bytes,
            &model.metadata,
            alt_ctx,
            kv_type,
            total_ram,
            available_ram,
            os_reserve,
            ram_budget,
            dedicated_gpu,
            None,
            false,
        );
        let alt_fits = out.ram.fits && out.vram.as_ref().is_none_or(|v| v.fits);
        alts.push(PlanAlternative {
            kind: AlternativeKind::LowerContext,
            label: format!("Reduce context to {alt_ctx} tokens"),
            fits: alt_fits,
            target_ctx: alt_ctx,
            kv_cache_type: kv_type,
            gpu_layers: out.recommended_ngl,
            cpu_moe: false,
            quantization: current_quant.clone(),
            estimated_ram_required_bytes: out.ram.required_bytes,
            estimated_vram_required_bytes: out.vram.as_ref().map(|v| v.required_bytes),
        });
    }

    // 2. Quantized KV cache alternatives
    let kv_candidates: &[KvCacheType] = match kv_type {
        KvCacheType::F16 => &[KvCacheType::Q8_0, KvCacheType::Q4_0],
        KvCacheType::Q8_0 => &[KvCacheType::Q4_0],
        KvCacheType::Q4_0 => &[],
    };
    for &cand_kv in kv_candidates {
        let out = evaluate_configuration(
            model.file_size_bytes,
            &model.metadata,
            target_ctx,
            cand_kv,
            total_ram,
            available_ram,
            os_reserve,
            ram_budget,
            dedicated_gpu,
            None,
            false,
        );
        let alt_fits = out.ram.fits && out.vram.as_ref().is_none_or(|v| v.fits);
        if !current_fits || alt_fits {
            alts.push(PlanAlternative {
                kind: AlternativeKind::QuantizedKvCache,
                label: format!("Quantize KV cache to {}", cand_kv.llama_flag_value()),
                fits: alt_fits,
                target_ctx,
                kv_cache_type: cand_kv,
                gpu_layers: out.recommended_ngl,
                cpu_moe: false,
                quantization: current_quant.clone(),
                estimated_ram_required_bytes: out.ram.required_bytes,
                estimated_vram_required_bytes: out.vram.as_ref().map(|v| v.required_bytes),
            });
        }
    }

    // 3. CPU/GPU split alternative when a dedicated GPU cannot take 100% of layers
    if let Some(ref vram) = current_eval.vram
        && vram.layers_offloaded < vram.total_layers
    {
        alts.push(PlanAlternative {
            kind: AlternativeKind::CpuGpuSplit,
            label: format!(
                "Split layers across GPU ({}/{}) and system RAM",
                vram.layers_offloaded, vram.total_layers
            ),
            fits: current_fits,
            target_ctx,
            kv_cache_type: kv_type,
            gpu_layers: current_eval.recommended_ngl,
            cpu_moe: false,
            quantization: current_quant.clone(),
            estimated_ram_required_bytes: current_eval.ram.required_bytes,
            estimated_vram_required_bytes: Some(vram.required_bytes),
        });
    }

    // 4. MoE expert offload alternative (--cpu-moe / --n-cpu-moe)
    if model.metadata.is_moe() && dedicated_gpu.is_some() {
        let out = evaluate_configuration(
            model.file_size_bytes,
            &model.metadata,
            target_ctx,
            kv_type,
            total_ram,
            available_ram,
            os_reserve,
            ram_budget,
            dedicated_gpu,
            None,
            true,
        );
        let alt_fits = out.ram.fits && out.vram.as_ref().is_none_or(|v| v.fits);
        alts.push(PlanAlternative {
            kind: AlternativeKind::MoeExpertOffload,
            label: format!(
                "Offload routed MoE experts ({} experts) to CPU (--cpu-moe)",
                model.metadata.expert_count.unwrap_or(0)
            ),
            fits: alt_fits,
            target_ctx,
            kv_cache_type: kv_type,
            gpu_layers: out.recommended_ngl,
            cpu_moe: true,
            quantization: current_quant.clone(),
            estimated_ram_required_bytes: out.ram.required_bytes,
            estimated_vram_required_bytes: out.vram.as_ref().map(|v| v.required_bytes),
        });
    }

    // 5. Lower quantization alternatives (falls back to 16.0 bpw when quantization is Unknown)
    let current_bpw = model
        .metadata
        .quantization
        .approx_bits_per_weight()
        .unwrap_or(16.0);
    {
        let lower_quants = model.metadata.quantization.next_lower_candidates();
        let mut best_fitting: Option<PlanAlternative> = None;
        let mut smallest_cand: Option<PlanAlternative> = None;

        for cand_quant in lower_quants {
            let Some(target_bpw) = cand_quant.approx_bits_per_weight() else {
                continue;
            };
            let scaled_size =
                ((model.file_size_bytes as f64) * (target_bpw / current_bpw)).round() as u64;
            let out = evaluate_configuration(
                scaled_size,
                &model.metadata,
                target_ctx,
                kv_type,
                total_ram,
                available_ram,
                os_reserve,
                ram_budget,
                dedicated_gpu,
                None,
                false,
            );
            let alt_fits = out.ram.fits && out.vram.as_ref().is_none_or(|v| v.fits);
            let alt = PlanAlternative {
                kind: AlternativeKind::LowerQuantization,
                label: format!("Switch to {} quantization", cand_quant.display_name()),
                fits: alt_fits,
                target_ctx,
                kv_cache_type: kv_type,
                gpu_layers: out.recommended_ngl,
                cpu_moe: false,
                quantization: cand_quant.display_name(),
                estimated_ram_required_bytes: out.ram.required_bytes,
                estimated_vram_required_bytes: out.vram.as_ref().map(|v| v.required_bytes),
            };
            if alt_fits && best_fitting.is_none() {
                best_fitting = Some(alt.clone());
            }
            smallest_cand = Some(alt);
        }

        if let Some(alt) = best_fitting.or(smallest_cand)
            && (!current_fits || alt.fits)
        {
            alts.push(alt);
        }
    }

    // Order: fitting options first, then preferred strategy order (context/KV -> split -> MoE -> lower quant).
    alts.sort_by_key(|a| (!a.fits, alternative_priority(a.kind)));
    alts
}

fn alternative_priority(kind: AlternativeKind) -> u8 {
    match kind {
        AlternativeKind::LowerContext => 0,
        AlternativeKind::QuantizedKvCache => 1,
        AlternativeKind::CpuGpuSplit => 2,
        AlternativeKind::MoeExpertOffload => 3,
        AlternativeKind::LowerQuantization => 4,
    }
}

/// Parses reported KV cache bytes from `llama.cpp` runtime log lines.
pub fn parse_llama_kv_cache_log(log: &str) -> Option<u64> {
    let mut kv_self_bytes: Option<u64> = None;
    let mut kv_buffer_sum: u64 = 0;
    let mut saw_kv_buffer = false;

    for line in log.lines() {
        let lower = line.to_ascii_lowercase();
        if lower.contains("kv self size")
            && let Some(bytes) = extract_mib_or_gib_after_equals(line)
        {
            kv_self_bytes = Some(bytes);
        } else if lower.contains("kv buffer size")
            && let Some(bytes) = extract_mib_or_gib_after_equals(line)
        {
            kv_buffer_sum = kv_buffer_sum.saturating_add(bytes);
            saw_kv_buffer = true;
        }
    }

    kv_self_bytes.or(saw_kv_buffer.then_some(kv_buffer_sum))
}

fn extract_mib_or_gib_after_equals(line: &str) -> Option<u64> {
    let (_, rhs) = line.split_once('=')?;
    let tokens: Vec<&str> = rhs.split_whitespace().collect();
    for pair in tokens.windows(2) {
        let Ok(val) = pair[0].parse::<f64>() else {
            continue;
        };
        if !val.is_finite() || val < 0.0 {
            continue;
        }
        let unit = pair[1].trim_matches(|c: char| !c.is_ascii_alphabetic());
        let scaled = if unit.eq_ignore_ascii_case("mib") {
            val * (MIB as f64)
        } else if unit.eq_ignore_ascii_case("gib") {
            val * (GIB as f64)
        } else if unit.eq_ignore_ascii_case("kib") {
            val * 1024.0
        } else {
            continue;
        };
        if scaled.is_finite() && scaled >= 0.0 && scaled <= (u64::MAX as f64) {
            return Some(scaled.round() as u64);
        }
    }
    None
}

/// Compares our estimated KV cache bytes against engine-reported KV cache bytes.
pub fn compare_kv_estimate(estimated_bytes: u64, reported_bytes: u64) -> KvValidationComparison {
    let delta_bytes = (estimated_bytes as i128 - reported_bytes as i128)
        .clamp(i64::MIN as i128, i64::MAX as i128) as i64;
    let (delta_percent, within_tolerance) = if reported_bytes == 0 {
        if estimated_bytes == 0 {
            (0.0, true)
        } else {
            (100.0, false)
        }
    } else {
        let pct = ((delta_bytes as f64) / (reported_bytes as f64)) * 100.0;
        let ok = pct.abs() <= 20.0 || (estimated_bytes >= reported_bytes && pct <= 25.0);
        (pct, ok)
    };
    KvValidationComparison {
        estimated_bytes,
        reported_bytes,
        delta_bytes,
        delta_percent,
        within_tolerance,
    }
}

/// Parses `llama-fit-params` or `--fit` output lines for GPU layer / context contrast.
pub fn parse_llama_fit_params_output(output: &str) -> Option<EngineFitContrast> {
    let trimmed = output.trim();
    if trimmed.is_empty() {
        return None;
    }

    let mut gpu_layers = None;
    let mut context_size = None;
    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    for pair in tokens.windows(2) {
        let flag = pair[0].trim();
        let val = pair[1].trim_matches(|c: char| !c.is_ascii_digit());
        if matches!(flag, "-ngl" | "--gpu-layers" | "--n-gpu-layers")
            && let Ok(parsed) = val.parse::<u32>()
        {
            gpu_layers = Some(parsed);
        } else if matches!(flag, "-c" | "--ctx-size")
            && let Ok(parsed) = val.parse::<u32>()
        {
            context_size = Some(parsed);
        }
    }

    Some(EngineFitContrast {
        gpu_layers,
        context_size,
        raw_summary: trimmed.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gguf::QuantizationType;
    use crate::hardware::{
        CpuInfo, Detected, GpuKind, GpuSource, HARDWARE_SCHEMA_V1, OsInfo, PowerState, RamInfo,
    };

    fn laptop_32gb_igpu(available_gib: u64) -> HardwareFingerprint {
        HardwareFingerprint {
            schema: HARDWARE_SCHEMA_V1.to_owned(),
            cpu: CpuInfo {
                model: Detected::known("AMD Ryzen 5 7530U".to_owned()),
                arch: "x86_64".to_owned(),
                physical_cores: Detected::known(6),
                logical_cores: Detected::known(12),
                instruction_sets: vec!["avx2".to_owned(), "fma".to_owned()],
            },
            ram: RamInfo {
                total_bytes: Detected::known(32 * GIB),
                available_bytes: Detected::known(available_gib * GIB),
                speed_mts: Detected::known(3200),
                channels: Detected::known(2),
                memory_type: Detected::known("DDR4".to_owned()),
                module_count: Detected::known(2),
            },
            gpus: vec![GpuInfo {
                name: "AMD Radeon (TM) Graphics".to_owned(),
                vendor: Some("AMD".to_owned()),
                kind: GpuKind::Integrated,
                vram_total_bytes: Detected::known(2 * GIB),
                vram_free_bytes: Detected::unknown("No engine probe"),
                shared_memory_bytes: Detected::known(15 * GIB),
                backend: Detected::unknown("No engine probe"),
                engine_device_id: None,
                source: GpuSource::System,
            }],
            gpu_detection_note: None,
            gpu_detection_note_code: None,
            os: OsInfo {
                family: "windows".to_owned(),
                name: Detected::known("Windows 11 Pro".to_owned()),
                version: Detected::known("26300".to_owned()),
            },
            power: Detected::known(PowerState::Ac),
        }
    }

    fn workstation_64gb_rtx_8gb() -> HardwareFingerprint {
        let mut hw = laptop_32gb_igpu(48);
        hw.ram.total_bytes = Detected::known(64 * GIB);
        hw.gpus.push(GpuInfo {
            name: "NVIDIA GeForce RTX 4060".to_owned(),
            vendor: Some("NVIDIA".to_owned()),
            kind: GpuKind::Dedicated,
            vram_total_bytes: Detected::known(8 * GIB),
            vram_free_bytes: Detected::known(7600 * MIB),
            shared_memory_bytes: Detected::known(32 * GIB),
            backend: Detected::known("cuda".to_owned()),
            engine_device_id: Some("CUDA0".to_owned()),
            source: GpuSource::Merged,
        });
        hw
    }

    fn workstation_64gb_rtx_24gb() -> HardwareFingerprint {
        let mut hw = laptop_32gb_igpu(48);
        hw.ram.total_bytes = Detected::known(64 * GIB);
        hw.gpus.push(GpuInfo {
            name: "NVIDIA GeForce RTX 4090".to_owned(),
            vendor: Some("NVIDIA".to_owned()),
            kind: GpuKind::Dedicated,
            vram_total_bytes: Detected::known(24 * GIB),
            vram_free_bytes: Detected::known(23 * GIB),
            shared_memory_bytes: Detected::known(32 * GIB),
            backend: Detected::known("cuda".to_owned()),
            engine_device_id: Some("CUDA0".to_owned()),
            source: GpuSource::Merged,
        });
        hw
    }

    #[allow(clippy::too_many_arguments)]
    fn make_model(
        name: &str,
        size_bytes: u64,
        n_layer: u32,
        n_embd: u32,
        n_head: u32,
        n_head_kv: u32,
        ctx: u32,
        quant: QuantizationType,
        expert_count: Option<u32>,
    ) -> ModelInfo {
        ModelInfo {
            schema: crate::gguf::MODEL_SCHEMA_V1.to_owned(),
            path: format!("{name}.gguf"),
            file_size_bytes: size_bytes,
            fast_hash: "00".repeat(32),
            metadata: GgufMetadata {
                version: 3,
                tensor_count: 200,
                metadata_kv_count: 20,
                architecture: "llama".to_owned(),
                name: Some(name.to_owned()),
                size_label: None,
                general_type: None,
                file_type: None,
                quantization: quant,
                quantization_version: Some(2),
                n_layer,
                n_embd,
                n_head,
                n_head_kv,
                key_length: None,
                value_length: None,
                context_length: ctx,
                sliding_window: None,
                expert_count,
                expert_used_count: expert_count.map(|_| 2),
                split_count: None,
                split_no: None,
            },
            split_files_found: None,
            split_files_missing: None,
        }
    }

    #[test]
    fn kv_cache_and_os_reserve_follow_stage1_formulas() {
        let model = make_model(
            "3B",
            2 * GIB,
            28,
            3072,
            24,
            8,
            131072,
            QuantizationType::Q4KM,
            None,
        );
        // 2 * 28 * 4096 * 8 * 128 * 2.0 = 469,762,048 bytes (448 MiB)
        assert_eq!(
            estimate_kv_cache_bytes(&model.metadata, 4096, KvCacheType::F16),
            469_762_048
        );
        // Q8_0 = 1.0625 bytes/elem
        assert_eq!(
            estimate_kv_cache_bytes(&model.metadata, 4096, KvCacheType::Q8_0),
            249_561_088
        );
        // Q4_0 = 0.5625 bytes/elem
        assert_eq!(
            estimate_kv_cache_bytes(&model.metadata, 4096, KvCacheType::Q4_0),
            132_120_576
        );

        // max(2 GiB, 15% of 8 GiB = 1.2 GiB) == 2 GiB
        assert_eq!(estimate_os_reserve_bytes(8 * GIB), 2 * GIB);
        // max(2 GiB, 15% of 32 GiB = 4.8 GiB) == 4.8 GiB
        assert_eq!(
            estimate_os_reserve_bytes(32 * GIB),
            ((32 * GIB) as f64 * 0.15).floor() as u64
        );
    }

    #[test]
    fn plans_small_3b_model_as_fitting_on_32gb_laptop() {
        let hw = laptop_32gb_igpu(16);
        let model = make_model(
            "Llama-3.2-3B-Q4_K_M",
            2 * GIB,
            28,
            3072,
            24,
            8,
            131072,
            QuantizationType::Q4KM,
            None,
        );
        let plan = plan_memory(&hw, &model, &PlanRequest::default());
        assert!(plan.fits);
        assert_eq!(plan.status, FitStatus::Fits);
        assert!(plan.max_context_tokens >= 32768);
        assert!(plan.vram.is_none());
        assert!(
            plan.warnings
                .iter()
                .any(|w| w.code == PlanWarningCode::IntegratedGpuSharedMemory)
        );
    }

    #[test]
    fn plans_large_70b_model_as_not_fitting_with_ranked_alternatives() {
        let hw = laptop_32gb_igpu(16);
        let model = make_model(
            "Llama-3.3-70B-Q4_K_M",
            42 * GIB,
            80,
            8192,
            64,
            8,
            131072,
            QuantizationType::Q4KM,
            None,
        );
        let plan = plan_memory(&hw, &model, &PlanRequest::default());
        assert!(!plan.fits);
        assert_eq!(plan.status, FitStatus::DoesNotFit);
        assert_eq!(plan.max_context_tokens, 0);
        assert!(
            plan.alternatives
                .iter()
                .any(|a| a.kind == AlternativeKind::LowerQuantization)
        );
    }

    #[test]
    fn plans_moe_model_on_dedicated_8gb_gpu_with_cpu_gpu_split_and_moe_offload() {
        let hw = workstation_64gb_rtx_8gb();
        let model = make_model(
            "Mixtral-8x7B-Q4_K_M",
            26 * GIB,
            32,
            4096,
            32,
            8,
            32768,
            QuantizationType::Q4KM,
            Some(8),
        );
        let plan = plan_memory(&hw, &model, &PlanRequest::default());
        let vram = plan.vram.as_ref().expect("dedicated GPU breakdown");
        assert!(vram.layers_offloaded > 0 && vram.layers_offloaded < vram.total_layers);
        assert!(plan.recommendations.suggested_cpu_moe);
        assert!(
            plan.alternatives
                .iter()
                .any(|a| a.kind == AlternativeKind::CpuGpuSplit)
        );
        assert!(
            plan.alternatives
                .iter()
                .any(|a| a.kind == AlternativeKind::MoeExpertOffload && a.fits)
        );
    }

    #[test]
    fn plans_8b_model_full_offload_on_24gb_dedicated_gpu() {
        let hw = workstation_64gb_rtx_24gb();
        let model = make_model(
            "Llama-3.1-8B-Q4_K_M",
            5 * GIB,
            32,
            4096,
            32,
            8,
            131072,
            QuantizationType::Q4KM,
            None,
        );
        let plan = plan_memory(&hw, &model, &PlanRequest::default());
        assert!(plan.fits);
        let vram = plan.vram.as_ref().expect("dedicated GPU breakdown");
        assert_eq!(vram.layers_offloaded, 32);
        assert_eq!(plan.ram.model_weights_bytes, 0);
        assert_eq!(plan.ram.kv_cache_bytes, 0);
    }

    #[test]
    fn lower_context_and_quantized_kv_recover_tight_ram_budget() {
        let hw = laptop_32gb_igpu(6);
        // 3.5 GiB weights + ~0.55 GiB compute = ~4.05 GiB before KV; safe budget = 5.4 GiB (90% of 6 GiB).
        // F16 at 16384 ctx = 2.0 GiB (6.05 GiB > 5.4 GiB -> does not fit);
        // Q8_0 = 1.0625 GiB (5.07 GiB -> fits); Q4_0 = 0.5625 GiB (fits).
        let model = make_model(
            "Model-8B-Q4_K_M",
            3_500 * MIB,
            32,
            4096,
            32,
            8,
            32768,
            QuantizationType::Q4KM,
            None,
        );
        let req = PlanRequest {
            target_ctx: Some(16384),
            kv_cache_type: KvCacheType::F16,
            goal: None,
        };
        let plan = plan_memory(&hw, &model, &req);
        assert!(!plan.fits);
        assert!(plan.max_context_tokens >= 512 && plan.max_context_tokens < 16384);
        assert!(
            plan.alternatives
                .iter()
                .any(|a| a.kind == AlternativeKind::LowerContext && a.fits)
        );
        assert!(
            plan.alternatives
                .iter()
                .any(|a| a.kind == AlternativeKind::QuantizedKvCache && a.fits)
        );
    }

    #[test]
    fn parses_llama_kv_logs_and_fit_params_for_validation() {
        let log = "\
llama_kv_cache_init: layer 0: dev = CPU
llama_kv_cache_init: KV self size  =  448.00 MiB, K (f16):  224.00 MiB, V (f16):  224.00 MiB
";
        let reported = parse_llama_kv_cache_log(log).expect("parse kv log");
        assert_eq!(reported, 448 * MIB);
        let cmp = compare_kv_estimate(469_762_048, reported);
        assert!(cmp.within_tolerance);

        let fit = parse_llama_fit_params_output("-ngl 24 -c 8192").expect("parse fit");
        assert_eq!(fit.gpu_layers, Some(24));
        assert_eq!(fit.context_size, Some(8192));
    }

    #[test]
    fn max_fitting_gpu_layers_uses_binary_search_for_huge_layer_counts() {
        let start = std::time::Instant::now();
        let n_layers = u32::MAX;
        let fitted = max_fitting_gpu_layers(20 * GIB, 2 * GIB, n_layers, 8 * GIB);
        let elapsed = start.elapsed();
        assert!(fitted > 0 && fitted < n_layers);
        assert!(
            elapsed < std::time::Duration::from_millis(100),
            "max_fitting_gpu_layers took too long ({elapsed:?}), expected O(log n_layers)"
        );

        // Verify exact match against boundary conditions on realistic layer counts.
        let fitted_32 = max_fitting_gpu_layers(26 * GIB, 512 * MIB, 32, 7 * GIB);
        let w_fit = split_layer_bytes(26 * GIB, fitted_32, 32);
        let kv_fit = split_layer_kv_bytes(512 * MIB, fitted_32, 32);
        assert!(w_fit + kv_fit + estimate_vram_compute_buffer_bytes(w_fit, kv_fit) <= 7 * GIB);
        let w_next = split_layer_bytes(26 * GIB, fitted_32 + 1, 32);
        let kv_next = split_layer_kv_bytes(512 * MIB, fitted_32 + 1, 32);
        assert!(w_next + kv_next + estimate_vram_compute_buffer_bytes(w_next, kv_next) > 7 * GIB);
    }

    #[test]
    fn full_gpu_offload_fits_when_available_ram_is_below_total_ram_os_reserve() {
        let mut hw = workstation_64gb_rtx_24gb();
        hw.ram.available_bytes = Detected::known(10 * GIB);
        let model = make_model(
            "Llama-3.1-8B-Q4_K_M",
            5 * GIB,
            32,
            4096,
            32,
            8,
            131072,
            QuantizationType::Q4KM,
            None,
        );
        let plan = plan_memory(&hw, &model, &PlanRequest::default());
        assert!(
            plan.fits,
            "8B model fully offloaded to 24 GiB VRAM with 10 GiB free RAM must fit"
        );
        assert_eq!(plan.status, FitStatus::Fits);
        assert!(plan.max_context_tokens >= 4096);

        // Missing split shards emit an explicit SplitModelIncomplete warning.
        let mut split_model = model;
        split_model.metadata.split_count = Some(8);
        split_model.split_files_found = Some(1);
        split_model.split_files_missing = Some(7);
        let split_plan = plan_memory(&hw, &split_model, &PlanRequest::default());
        assert!(
            split_plan
                .warnings
                .iter()
                .any(|w| w.code == PlanWarningCode::SplitModelIncomplete)
        );
    }

    #[test]
    fn moe_planning_recomputes_ngl_and_disables_cpu_moe_on_cpu_only() {
        // CPU-only / iGPU machine must not recommend --cpu-moe.
        let cpu_hw = laptop_32gb_igpu(28);
        let mixtral = make_model(
            "Mixtral-8x7B-Q4_K_M",
            26 * GIB,
            32,
            4096,
            32,
            8,
            32768,
            QuantizationType::Q4KM,
            Some(8),
        );
        let cpu_plan = plan_memory(&cpu_hw, &mixtral, &PlanRequest::default());
        assert!(
            !cpu_plan.recommendations.suggested_cpu_moe,
            "CPU-only hardware should not recommend --cpu-moe"
        );

        // Dedicated 8 GiB GPU with Mixtral 8x7B should recommend --cpu-moe AND recompute
        // suggested_gpu_layers so attention layers actually fit on GPU (not ~8).
        let gpu_hw = workstation_64gb_rtx_8gb();
        let gpu_plan = plan_memory(&gpu_hw, &mixtral, &PlanRequest::default());
        assert!(gpu_plan.recommendations.suggested_cpu_moe);
        assert!(
            gpu_plan.recommendations.suggested_gpu_layers.unwrap_or(0) >= 32,
            "with --cpu-moe, Mixtral attention layers should offload to 8 GiB GPU, got {:?}",
            gpu_plan.recommendations.suggested_gpu_layers
        );

        // 64-expert MoE (40 GiB) on 8 GiB VRAM: non-expert weights are ~5% (~2 GiB), not 25% (10 GiB).
        let deep_moe = make_model(
            "Qwen3-MoE-64E-Q4_K_M",
            40 * GIB,
            32,
            4096,
            32,
            8,
            32768,
            QuantizationType::Q4KM,
            Some(64),
        );
        let deep_plan = plan_memory(&gpu_hw, &deep_moe, &PlanRequest::default());
        assert!(deep_plan.recommendations.suggested_cpu_moe);
        assert!(
            deep_plan.recommendations.suggested_gpu_layers.unwrap_or(0) >= 32,
            "64-expert MoE non-expert fraction should allow full attention offload, got {:?}",
            deep_plan.recommendations.suggested_gpu_layers
        );
    }

    #[test]
    fn moe_planning_disables_cpu_moe_when_moe_ram_does_not_fit() {
        // 8 GiB dedicated GPU, but only 16 GiB RAM (12 GiB available):
        // 26 GiB Mixtral expert weights cannot fit in RAM under --cpu-moe.
        let mut tight_hw = workstation_64gb_rtx_8gb();
        tight_hw.ram.total_bytes = Detected::known(16 * GIB);
        tight_hw.ram.available_bytes = Detected::known(12 * GIB);

        let mixtral = make_model(
            "Mixtral-8x7B-Q4_K_M",
            26 * GIB,
            32,
            4096,
            32,
            8,
            32768,
            QuantizationType::Q4KM,
            Some(8),
        );
        let plan = plan_memory(&tight_hw, &mixtral, &PlanRequest::default());
        assert!(
            !plan.recommendations.suggested_cpu_moe,
            "must NOT activate suggested_cpu_moe when moe_eval.ram.fits is false"
        );
        assert!(
            plan.recommendations.suggested_gpu_layers.unwrap_or(0) < 32,
            "must NOT overwrite suggested_gpu_layers with moe_eval ngl when --cpu-moe does not fit in RAM, got {:?}",
            plan.recommendations.suggested_gpu_layers
        );

        // Even when base split fits (64 GiB total / 25 GiB available -> 22.5 GiB budget:
        // ~6.5 GiB on 8 GiB GPU + ~19.5 GiB weights + compute/KV in RAM), pushing ~21.8 GiB
        // of experts + compute under --cpu-moe exceeds 22.5 GiB and must stay disabled.
        let mut borderline_hw = workstation_64gb_rtx_8gb();
        borderline_hw.ram.total_bytes = Detected::known(64 * GIB);
        borderline_hw.ram.available_bytes = Detected::known(25 * GIB);
        let borderline_plan = plan_memory(&borderline_hw, &mixtral, &PlanRequest::default());
        assert!(borderline_plan.ram.fits);
        assert!(
            !borderline_plan.recommendations.suggested_cpu_moe,
            "must NOT enable --cpu-moe when moe_eval exceeds RAM budget even if base split fits"
        );
        assert!(
            borderline_plan
                .recommendations
                .suggested_gpu_layers
                .unwrap_or(0)
                < 32
        );
    }

    #[test]
    fn split_layer_bytes_is_continuous_and_handles_unknown_quant_and_non_finite_kv_log() {
        // -ngl n_layers leaves output/embed in RAM; -ngl (n_layers + 1) offloads 100%.
        let total = 33 * GIB;
        assert_eq!(split_layer_bytes(total, 32, 32), 32 * GIB);
        assert_eq!(split_layer_bytes(total, 33, 32), 33 * GIB);

        // Full offload recommends n_layers + 1 for llama.cpp output tensor offload.
        let hw24 = workstation_64gb_rtx_24gb();
        let model8b = make_model(
            "Llama-3.1-8B-Q4_K_M",
            5 * GIB,
            32,
            4096,
            32,
            8,
            131072,
            QuantizationType::Q4KM,
            None,
        );
        let plan24 = plan_memory(&hw24, &model8b, &PlanRequest::default());
        assert_eq!(plan24.recommendations.suggested_gpu_layers, Some(33));

        // Unknown quantization still produces LowerQuantization alternatives when oversized.
        let laptop = laptop_32gb_igpu(16);
        let unknown_big = make_model(
            "Huge-Unknown",
            42 * GIB,
            80,
            8192,
            64,
            8,
            32768,
            QuantizationType::Unknown {
                file_type: Some(999),
            },
            None,
        );
        let unknown_plan = plan_memory(&laptop, &unknown_big, &PlanRequest::default());
        assert!(
            unknown_plan
                .alternatives
                .iter()
                .any(|a| a.kind == AlternativeKind::LowerQuantization)
        );

        // Non-finite or negative KV log tokens must be rejected.
        assert_eq!(parse_llama_kv_cache_log("KV self size = inf MiB"), None);
        assert_eq!(parse_llama_kv_cache_log("KV self size = NaN GiB"), None);
        assert_eq!(parse_llama_kv_cache_log("KV self size = -10.0 MiB"), None);
    }

    #[test]
    fn planner_handles_unknown_zero_ram_sliding_window_fits_tight_and_compare_kv_extremes() {
        let model = make_model(
            "Mistral-7B-Q4_K_M",
            4 * GIB,
            32,
            4096,
            32,
            8,
            32768,
            QuantizationType::Q4KM,
            None,
        );

        // 1. Unknown available RAM falls back conservatively to 50% of total RAM with warning.
        let mut unknown_ram_hw = laptop_32gb_igpu(16);
        unknown_ram_hw.ram.available_bytes = Detected::unknown("probe failed");
        let unknown_plan = plan_memory(&unknown_ram_hw, &model, &PlanRequest::default());
        assert!(
            unknown_plan
                .warnings
                .iter()
                .any(|w| w.code == PlanWarningCode::AvailableRamUnknownFallback)
        );

        // 2. Zero available RAM produces DoesNotFit safely without panicking.
        let zero_ram_hw = laptop_32gb_igpu(0);
        let zero_plan = plan_memory(&zero_ram_hw, &model, &PlanRequest::default());
        assert_eq!(zero_plan.status, FitStatus::DoesNotFit);
        assert!(!zero_plan.fits);

        // 3. Sliding window emits SlidingWindowReducesActualKv warning.
        let mut sw_model = model.clone();
        sw_model.metadata.sliding_window = Some(4096);
        let sw_plan = plan_memory(
            &laptop_32gb_igpu(16),
            &sw_model,
            &PlanRequest {
                target_ctx: Some(8192),
                kv_cache_type: KvCacheType::F16,
                goal: None,
            },
        );
        assert!(
            sw_plan
                .warnings
                .iter()
                .any(|w| w.code == PlanWarningCode::SlidingWindowReducesActualKv)
        );

        // 4. FitsTight triggers TightMemoryHeadroom warning (usage > 80% and <= 100% of safe budget).
        // 4 GiB model + 512 MiB KV (4K ctx) + ~512 MiB compute ≈ 5.0 GiB.
        // Available 7 GiB -> budget ≈ 6.3 GiB -> 5.0 / 6.3 ≈ 79%; at 6.2 GiB available -> budget ≈ 5.58 GiB -> ~90%.
        let mut tight_hw = laptop_32gb_igpu(6);
        tight_hw.ram.available_bytes = Detected::known((6 * GIB) + (200 * MIB));
        let tight_plan = plan_memory(
            &tight_hw,
            &model,
            &PlanRequest {
                target_ctx: Some(4096),
                kv_cache_type: KvCacheType::F16,
                goal: None,
            },
        );
        assert_eq!(tight_plan.status, FitStatus::FitsTight);
        assert!(
            tight_plan
                .warnings
                .iter()
                .any(|w| w.code == PlanWarningCode::TightMemoryHeadroom)
        );

        // 5. compare_kv_estimate handles 0 and extreme values cleanly without NaN/Inf/panic.
        let zero_zero = compare_kv_estimate(0, 0);
        assert_eq!(zero_zero.delta_bytes, 0);
        assert!(zero_zero.delta_percent.is_finite());
        assert!(zero_zero.within_tolerance);

        let zero_rep = compare_kv_estimate(1024, 0);
        assert!(zero_rep.delta_percent.is_finite());
        assert!(!zero_rep.within_tolerance);

        let extreme = compare_kv_estimate(u64::MAX / 4, 1);
        assert!(extreme.delta_percent.is_finite());
    }

    #[test]
    fn recommend_model_size_and_size_fit_match_planner_across_sample_machines() {
        let ref_req = PlanRequest {
            target_ctx: Some(DEFAULT_CONTEXT_CAP),
            kv_cache_type: KvCacheType::F16,
            goal: None,
        };

        // 1. 8 GiB laptop (5 GiB available), no dedicated GPU.
        let mut hw_8gb = laptop_32gb_igpu(5);
        hw_8gb.ram.total_bytes = Detected::known(8 * GIB);
        hw_8gb.gpus.clear();
        let rec_8gb = recommend_model_size(&hw_8gb);
        assert_eq!(rec_8gb.status, ModelSizeRecommendationStatus::Recommended);
        assert!(!rec_8gb.has_dedicated_gpu);
        assert!(!rec_8gb.integrated_gpu_shared_memory);
        let min_8 = rec_8gb.recommended_min_bytes.expect("min 8gb");
        let max_8 = rec_8gb.recommended_max_bytes.expect("max 8gb");
        let tight_8 = rec_8gb.tight_max_bytes.expect("tight 8gb");
        assert!(min_8 <= max_8 && max_8 < tight_8);
        let model_8_max = make_model(
            "ref_8",
            max_8,
            32,
            4096,
            32,
            8,
            DEFAULT_CONTEXT_CAP,
            QuantizationType::Q4KM,
            None,
        );
        let plan_8_max = plan_memory(&hw_8gb, &model_8_max, &ref_req);
        assert_eq!(plan_8_max.status, FitStatus::Fits);
        let model_8_tight = make_model(
            "ref_8_t",
            tight_8,
            32,
            4096,
            32,
            8,
            DEFAULT_CONTEXT_CAP,
            QuantizationType::Q4KM,
            None,
        );
        assert_ne!(
            plan_memory(&hw_8gb, &model_8_tight, &ref_req).status,
            FitStatus::DoesNotFit
        );
        assert_eq!(
            estimate_fit_by_file_size(&hw_8gb, Some(max_8)),
            SizeFitEstimate::Fits
        );
        assert_eq!(
            estimate_fit_by_file_size(&hw_8gb, Some(tight_8)),
            SizeFitEstimate::FitsTight
        );
        assert_eq!(
            estimate_fit_by_file_size(&hw_8gb, Some(tight_8 + GIB)),
            SizeFitEstimate::DoesNotFit
        );

        // 2. 32 GiB laptop (20 GiB available) with integrated GPU sharing RAM.
        let hw_32gb = laptop_32gb_igpu(20);
        let rec_32gb = recommend_model_size(&hw_32gb);
        assert_eq!(rec_32gb.status, ModelSizeRecommendationStatus::Recommended);
        assert!(!rec_32gb.has_dedicated_gpu);
        assert!(rec_32gb.integrated_gpu_shared_memory);
        let max_32 = rec_32gb.recommended_max_bytes.expect("max 32gb");
        assert!(max_32 > max_8);
        let model_32 = make_model(
            "ref_32",
            max_32,
            32,
            4096,
            32,
            8,
            DEFAULT_CONTEXT_CAP,
            QuantizationType::Q4KM,
            None,
        );
        assert_eq!(
            plan_memory(&hw_32gb, &model_32, &ref_req).status,
            FitStatus::Fits
        );

        // 3. 64 GiB workstation with 8 GiB dedicated GPU (VRAM + RAM offload).
        let hw_64gb = workstation_64gb_rtx_8gb();
        let rec_64gb = recommend_model_size(&hw_64gb);
        assert_eq!(rec_64gb.status, ModelSizeRecommendationStatus::Recommended);
        assert!(rec_64gb.has_dedicated_gpu);
        let max_gpu = rec_64gb.recommended_max_bytes.expect("gpu max");
        let max_split = rec_64gb.max_with_ram_offload_bytes.expect("split max");
        assert!(max_split > max_gpu);
        let model_gpu = make_model(
            "ref_gpu",
            max_gpu,
            32,
            4096,
            32,
            8,
            DEFAULT_CONTEXT_CAP,
            QuantizationType::Q4KM,
            None,
        );
        assert_eq!(
            plan_memory(&hw_64gb, &model_gpu, &ref_req).status,
            FitStatus::Fits
        );
        let model_split = make_model(
            "ref_split",
            max_split,
            32,
            4096,
            32,
            8,
            DEFAULT_CONTEXT_CAP,
            QuantizationType::Q4KM,
            None,
        );
        assert_ne!(
            plan_memory(&hw_64gb, &model_split, &ref_req).status,
            FitStatus::DoesNotFit
        );

        // 4. Unknown RAM or missing file size never invents a range or claims "Fits".
        let mut hw_unknown = laptop_32gb_igpu(16);
        hw_unknown.ram.available_bytes = Detected::unknown("unavailable");
        let rec_unknown = recommend_model_size(&hw_unknown);
        assert_eq!(rec_unknown.status, ModelSizeRecommendationStatus::Unknown);
        assert!(rec_unknown.recommended_min_bytes.is_none());
        assert!(rec_unknown.recommended_max_bytes.is_none());
        assert_eq!(
            estimate_fit_by_file_size(&hw_unknown, Some(2 * GIB)),
            SizeFitEstimate::Unknown
        );
        assert_eq!(
            estimate_fit_by_file_size(&hw_32gb, None),
            SizeFitEstimate::Unknown
        );
        assert_eq!(
            estimate_fit_by_file_size(&hw_32gb, Some(0)),
            SizeFitEstimate::Unknown
        );

        // 5. Very low free RAM reports InsufficientMemory without inventing a positive range.
        let mut hw_low = laptop_32gb_igpu(1);
        hw_low.ram.total_bytes = Detected::known(4 * GIB);
        let rec_low = recommend_model_size(&hw_low);
        assert_eq!(
            rec_low.status,
            ModelSizeRecommendationStatus::InsufficientMemory
        );
        assert!(rec_low.recommended_max_bytes.is_none());
    }
}
