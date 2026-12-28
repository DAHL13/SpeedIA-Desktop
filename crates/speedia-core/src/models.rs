//! Model folder scanner, metadata scan cache, and memory-bandwidth speed estimation (Stage 6).
//!
//! Enforces Decision D14 limits (`.gguf` only, max depth 3, max 2000 files, no symlinks or
//! Windows directory junctions, no UNC/device paths, skip `mmproj` and 0-byte files, deduplicate
//! multipart split shards into one model entry) and Decision D15 performance provenance
//! (`measured`, `partial`, `estimated`, or `unavailable`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::gguf::{
    ModelInfo, QuantizationType, aggregate_split_gguf_sizes, parse_split_gguf_filename,
    read_model_info,
};
use crate::hardware::HardwareFingerprint;
use crate::planner::{FitStatus, MemoryPlan, PlanRequest, plan_memory};
use crate::restore::now_unix_ms;
use crate::tuner::{BenchCacheKey, BenchCacheStore};
use crate::{
    CoreError, OptimizationGoal, StateFileSchemaStatus, backup_legacy_schema_file,
    ensure_writable_schema, format_newer_schema_notice, inspect_state_file_schema,
    quarantine_corrupt_file, read_bounded_utf8_file, validate_schema, write_atomic_unique,
};

/// Versioned schema identifier for persisted [`ModelScanCacheStore`] (`model_scan_cache.json`).
pub const MODEL_SCAN_CACHE_SCHEMA_V1: &str = "speedia.model_scan_cache.v1";

/// Maximum number of configured model folders accepted in settings / IPC.
pub const MAX_MODEL_FOLDERS: usize = 32;

/// Maximum UTF-8 byte length permitted for a single folder or model path in IPC/settings.
pub const MAX_MODEL_PATH_LEN: usize = 1024;

/// Maximum directory recursion depth relative to each configured root folder (D14).
pub const MAX_SCAN_DEPTH: usize = 3;

/// Maximum number of `.gguf` files inspected in a single scan (D14).
pub const MAX_SCAN_FILES: usize = 2000;

/// Maximum total filesystem entries visited across all folders in a single scan to prevent
/// denial-of-service on huge unrelated directory trees.
pub const MAX_SCAN_VISITED_ENTRIES: usize = 20_000;

/// Default wall-clock scan timeout in seconds.
pub const DEFAULT_SCAN_TIMEOUT_SECS: u64 = 30;

/// Maximum size permitted when loading `model_scan_cache.json` (8 MiB).
pub const MAX_SCAN_CACHE_BYTES: u64 = 8 * 1024 * 1024;

/// Maximum number of entries retained in `model_scan_cache.json`.
pub const MAX_SCAN_CACHE_ENTRIES: usize = 4000;

/// Maximum number of per-file scan warnings returned in a single [`ModelScanResult`].
pub const MAX_SCAN_WARNINGS: usize = 200;

/// Bytes transferred per DDR channel per transfer (64-bit bus = 8 bytes).
pub const DDR_BYTES_PER_CHANNEL: f64 = 8.0;

/// Calibrated effective memory-bandwidth utilization factor for CPU/unified-RAM token decode.
///
/// **Single-device calibration warning (Decision D20):**
/// Both this constant and [`MOE_SHARED_WEIGHT_FRACTION`] were calibrated from two real
/// measurements on a **single reference machine** (AMD Ryzen 5 7530U, dual-channel DDR4-3200,
/// `51.2 GB/s` theoretical peak -> `40.45 GB/s` effective, integrated Radeon GPU, Windows 11,
/// `llama.cpp b13091`, recorded in `docs/pruebas/`):
/// - `Llama-3.2-3B-Instruct-Q4_K_M.gguf` (`2.019 GB`, dense): predicts `20.0 tok/s` vs `~20.0-20.4 tok/s` measured.
/// - `gpt-oss-20b-MXFP4.gguf` (`12.110 GB`, MoE `4/32` with [`MOE_SHARED_WEIGHT_FRACTION`]):
///   predicts `13.0 tok/s` vs `~12.3-13.5 tok/s` measured (`-ngl 0`).
///
/// The estimate is therefore indicative only and applies exclusively when weights are read from
/// system RAM (CPU-only or integrated GPU with shared memory), never when layers are offloaded
/// to a dedicated GPU.
///
/// **How to recalibrate:**
/// 1. Measure at least two dense models and two MoE models with `-ngl 0` across additional
///    DDR4/DDR5/LPDDR hosts whose RAM speed and channel count are known.
/// 2. For dense models, compute `efficiency = (tg_measured * model_size_bytes) / theoretical_ram_bw_bps`
///    and set `RAM_BANDWIDTH_EFFICIENCY` to the median across hosts.
/// 3. For MoE models, solve `active_fraction = (effective_bw_bps / tg_measured) / model_size_bytes`
///    and fit `MOE_SHARED_WEIGHT_FRACTION = (active_fraction - r) / (1.0 - r)` where
///    `r = expert_used_count / expert_count`.
/// 4. Update the calibration constants and verify the tolerance tests in `models::tests`.
pub const RAM_BANDWIDTH_EFFICIENCY: f64 = 0.79;

/// Approximate fraction of total GGUF bytes occupied by always-active non-expert weights
/// (token embeddings, output head, attention projections, and layer norms) in MoE models.
///
/// Calibrated alongside [`RAM_BANDWIDTH_EFFICIENCY`] on a single reference host (see its doc
/// comment for scope and recalibration steps). Active bytes read per generated token are modeled as:
/// `file_size * (MOE_SHARED_WEIGHT_FRACTION + (1 - MOE_SHARED_WEIGHT_FRACTION) * (used / total))`.
pub const MOE_SHARED_WEIGHT_FRACTION: f64 = 0.15;

/// Dense vs Mixture-of-Experts architecture summary for a scanned model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ModelArchitectureKind {
    Dense,
    Moe {
        expert_count: u32,
        expert_used_count: Option<u32>,
    },
}

/// Multipart split-GGUF status for a scanned model entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum MultipartStatus {
    SingleFile,
    Complete {
        shards: u32,
    },
    Incomplete {
        found: u32,
        expected: u32,
        missing: u32,
    },
}

/// Machine-readable reason why rough speed estimation could not be computed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EstimateUnavailableReason {
    UnknownRamBandwidth,
    UnknownMoeActiveExperts,
    ZeroModelSize,
    DedicatedGpuOffload,
}

/// Performance figure and provenance for a model entry (Decisions D15 & D19).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum ModelPerformance {
    /// Complete benchmark entry matching the current environment and power state in `bench_cache.json`.
    Measured {
        tg_tokens_per_sec: f64,
        pp_tokens_per_sec: f64,
        goal: OptimizationGoal,
        #[serde(default)]
        is_estimated: bool,
    },
    /// Complete benchmark entry matching the current environment under a different power state
    /// (Decision D19, display-only in the Model Explorer; never used to silently hydrate launch profiles).
    MeasuredOtherPowerState {
        tg_tokens_per_sec: f64,
        pp_tokens_per_sec: f64,
        goal: OptimizationGoal,
        power_state: String,
    },
    /// Partial benchmark entry (time budget exhausted) matching the current environment.
    Partial {
        tg_tokens_per_sec: f64,
        pp_tokens_per_sec: f64,
        goal: OptimizationGoal,
        steps_done: u32,
        steps_total: u32,
    },
    /// Bandwidth-based rough estimate when no compatible benchmark exists.
    Estimated {
        tg_tokens_per_sec: f64,
        effective_bandwidth_gbps: f64,
        active_bytes_per_token: u64,
        efficiency_factor: f64,
    },
    /// Speed cannot be estimated reliably from current hardware/model metadata.
    Unavailable {
        reason_code: EstimateUnavailableReason,
        reason: String,
    },
}

impl ModelPerformance {
    /// Returns the representative generation tokens/s if known (measured, partial, or estimated).
    pub fn tg_tokens_per_sec(&self) -> Option<f64> {
        match self {
            Self::Measured {
                tg_tokens_per_sec, ..
            }
            | Self::MeasuredOtherPowerState {
                tg_tokens_per_sec, ..
            }
            | Self::Partial {
                tg_tokens_per_sec, ..
            }
            | Self::Estimated {
                tg_tokens_per_sec, ..
            } => Some(*tg_tokens_per_sec),
            Self::Unavailable { .. } => None,
        }
    }

    /// Returns `true` when the displayed figure is an unbenchmarked rough estimate.
    pub fn is_estimated(&self) -> bool {
        matches!(self, Self::Estimated { .. })
    }
}

/// Machine-readable reason code when a configured folder cannot be scanned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FolderScanErrorCode {
    NotFound,
    NotDirectory,
    PermissionDenied,
    SymlinkRejected,
    InvalidPath,
    ReadFailed,
}

/// Error reported for a single configured model folder without aborting other folders.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderScanError {
    pub folder: String,
    pub code: FolderScanErrorCode,
    pub message: String,
}

/// Non-fatal per-file warning emitted during a model folder scan (e.g. corrupt GGUF header).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelScanWarning {
    pub path: String,
    pub message: String,
}

/// Normalized summary of a discovered GGUF model in the Model Explorer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelEntry {
    pub path: String,
    pub folder: String,
    pub name: String,
    pub file_name: String,
    pub total_size_bytes: u64,
    pub fast_hash: String,
    pub architecture: String,
    pub quantization: QuantizationType,
    pub quantization_label: String,
    pub parameter_label: Option<String>,
    pub architecture_kind: ModelArchitectureKind,
    pub max_context_tokens: u32,
    pub fit_max_context_tokens: u32,
    pub multipart: MultipartStatus,
    pub fit_status: FitStatus,
    pub fits: bool,
    pub performance: ModelPerformance,
    pub modified_unix_secs: u64,
}

/// Full output returned by [`scan_model_folders`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelScanResult {
    pub folders: Vec<String>,
    pub models: Vec<ModelEntry>,
    pub folder_errors: Vec<FolderScanError>,
    pub warnings: Vec<ModelScanWarning>,
    pub scanned_files: usize,
    pub cancelled: bool,
    pub timed_out: bool,
    pub truncated_file_limit: bool,
    pub scanned_at_unix_ms: u64,
}

/// Options governing folder scanning limits and benchmark cache lookup.
#[derive(Debug, Clone)]
pub struct ModelScanOptions {
    pub max_depth: usize,
    pub max_files: usize,
    pub timeout: Duration,
    pub engine_version: Option<String>,
    pub engine_backends: Vec<String>,
}

impl Default for ModelScanOptions {
    fn default() -> Self {
        Self {
            max_depth: MAX_SCAN_DEPTH,
            max_files: MAX_SCAN_FILES,
            timeout: Duration::from_secs(DEFAULT_SCAN_TIMEOUT_SECS),
            engine_version: None,
            engine_backends: Vec::new(),
        }
    }
}

/// Cached immutable GGUF metadata entry keyed by `(path, single_file_size, modified_unix_secs)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelScanCacheEntry {
    pub path: String,
    pub single_file_size: u64,
    pub modified_unix_secs: u64,
    pub model_info: ModelInfo,
    pub cached_at_unix_ms: u64,
}

/// Persistent metadata cache (`model_scan_cache.json`) avoiding repeated GGUF header reads
/// when files have not changed on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelScanCacheStore {
    pub schema: String,
    #[serde(default)]
    pub entries: Vec<ModelScanCacheEntry>,
}

impl Default for ModelScanCacheStore {
    fn default() -> Self {
        Self::new()
    }
}

impl ModelScanCacheStore {
    /// Creates an empty v1 model scan cache store.
    pub fn new() -> Self {
        Self {
            schema: MODEL_SCAN_CACHE_SCHEMA_V1.to_owned(),
            entries: Vec::new(),
        }
    }

    /// Validates schema version, bounded entry count, and stored path lengths.
    pub fn validate(&self) -> Result<(), CoreError> {
        validate_schema(&self.schema, MODEL_SCAN_CACHE_SCHEMA_V1)?;
        if self.entries.len() > MAX_SCAN_CACHE_ENTRIES {
            return Err(CoreError::Validation(format!(
                "model scan cache contains too many entries ({} > {MAX_SCAN_CACHE_ENTRIES})",
                self.entries.len()
            )));
        }
        for entry in &self.entries {
            if entry.path.is_empty() || entry.path.len() > MAX_MODEL_PATH_LEN {
                return Err(CoreError::Validation(
                    "model scan cache contains invalid path length".to_owned(),
                ));
            }
            validate_schema(&entry.model_info.schema, crate::gguf::MODEL_SCHEMA_V1)?;
        }
        Ok(())
    }

    /// Loads `model_scan_cache.json` with strict size bounds, returning empty when absent.
    pub fn load_from_path(path: &Path) -> Result<Self, CoreError> {
        if !path.is_file() {
            return Ok(Self::new());
        }
        let raw = read_bounded_utf8_file(path, MAX_SCAN_CACHE_BYTES)?;
        let store: Self = serde_json::from_str(&raw)?;
        store.validate()?;
        Ok(store)
    }

    /// Loads `model_scan_cache.json`, preserving newer-schema files untouched (D18), backing up
    /// older-schema caches to `.vN.bak`, and quarantining corrupt files to `.corrupt.*.bak`.
    pub fn load_or_quarantine(path: &Path) -> (Self, Option<String>) {
        match inspect_state_file_schema(
            path,
            MAX_SCAN_CACHE_BYTES,
            "model_scan_cache",
            1,
            Some("entries"),
        ) {
            StateFileSchemaStatus::Newer { found_schema, .. } => (
                Self::new(),
                Some(format_newer_schema_notice(
                    "model_scan_cache.json",
                    &found_schema,
                    MODEL_SCAN_CACHE_SCHEMA_V1,
                )),
            ),
            StateFileSchemaStatus::Older {
                found_schema,
                found_version,
                item_count,
            } => {
                let legacy_count = item_count.unwrap_or(0);
                let backup_note = match backup_legacy_schema_file(path, found_version) {
                    Some(bak) => format!(" Backed up legacy file to '{}'.", bak.display()),
                    None => String::new(),
                };
                (
                    Self::new(),
                    Some(format!(
                        "model_scan_cache.json uses legacy schema '{found_schema}'; invalidated {legacy_count} old entry(ies) and started a clean '{MODEL_SCAN_CACHE_SCHEMA_V1}' cache.{backup_note}"
                    )),
                )
            }
            StateFileSchemaStatus::Missing
            | StateFileSchemaStatus::Current
            | StateFileSchemaStatus::CorruptOrInvalid => match Self::load_from_path(path) {
                Ok(store) => (store, None),
                Err(err) => {
                    let warning = match quarantine_corrupt_file(path) {
                        Some(bak) => format!(
                            "model_scan_cache.json was unreadable or invalid ({err}); backed up to '{}' and started a clean scan cache.",
                            bak.display()
                        ),
                        None => format!(
                            "model_scan_cache.json was unreadable or invalid ({err}); starting a clean scan cache."
                        ),
                    };
                    (Self::new(), Some(warning))
                }
            },
        }
    }

    /// Atomically persists `model_scan_cache.json` to `path`, refusing to overwrite newer-schema files (D18).
    pub fn save_to_path(&self, path: &Path) -> Result<(), CoreError> {
        ensure_writable_schema(path, MAX_SCAN_CACHE_BYTES, "model_scan_cache", 1)?;
        self.validate()?;
        let payload = serde_json::to_string_pretty(self)?;
        write_atomic_unique(path, payload.as_bytes())
    }

    /// Looks up a cached [`ModelInfo`] if `(path, single_file_size, modified_unix_secs)` match.
    pub fn get(
        &self,
        path: &str,
        single_file_size: u64,
        modified_unix_secs: u64,
    ) -> Option<&ModelInfo> {
        self.entries
            .iter()
            .find(|e| {
                paths_equal_for_os(&e.path, path)
                    && e.single_file_size == single_file_size
                    && e.modified_unix_secs == modified_unix_secs
            })
            .map(|e| &e.model_info)
    }

    /// Inserts or updates a cache entry and enforces [`MAX_SCAN_CACHE_ENTRIES`].
    pub fn upsert(
        &mut self,
        path: String,
        single_file_size: u64,
        modified_unix_secs: u64,
        model_info: ModelInfo,
    ) {
        if path.is_empty() || path.len() > MAX_MODEL_PATH_LEN {
            return;
        }
        let now = now_unix_ms();
        let entry = ModelScanCacheEntry {
            path: path.clone(),
            single_file_size,
            modified_unix_secs,
            model_info,
            cached_at_unix_ms: now,
        };
        if let Some(existing) = self
            .entries
            .iter_mut()
            .find(|e| paths_equal_for_os(&e.path, &path))
        {
            *existing = entry;
        } else {
            self.entries.push(entry);
        }
        if self.entries.len() > MAX_SCAN_CACHE_ENTRIES {
            self.entries
                .sort_by_key(|e| std::cmp::Reverse(e.cached_at_unix_ms));
            self.entries.truncate(MAX_SCAN_CACHE_ENTRIES);
        }
    }

    /// Removes cache entries whose paths are no longer present in `valid_paths`.
    pub fn retain_paths(&mut self, valid_paths: &HashSet<String>) {
        self.entries
            .retain(|e| valid_paths.contains(&normalize_path_key(&e.path)));
    }
}

/// Returns `true` when `plan` offloads one or more model layers onto a dedicated GPU,
/// where VRAM bandwidth rather than system RAM bandwidth governs decode speed (Decision D20).
fn plan_offloads_to_dedicated_gpu(hardware: &HardwareFingerprint, plan: &MemoryPlan) -> bool {
    if hardware.best_dedicated_gpu().is_none() {
        return false;
    }
    let vram_offloaded = plan.vram.as_ref().is_some_and(|v| v.layers_offloaded > 0);
    let suggested_offloaded = plan
        .recommendations
        .suggested_gpu_layers
        .is_some_and(|n| n > 0);
    vram_offloaded || suggested_offloaded
}

/// Computes a bandwidth-based rough speed estimate (`tokens/s ≈ effective_bw / bytes_per_token`)
/// using the default memory plan for `hardware` and `model` (Decision D20).
///
/// Returns [`ModelPerformance::Unavailable`] with [`EstimateUnavailableReason::DedicatedGpuOffload`]
/// whenever the memory plan offloads layers onto a dedicated GPU. CPU-only and integrated-GPU
/// (shared memory) systems continue to receive the indicative RAM-bandwidth estimate.
pub fn estimate_model_speed(hardware: &HardwareFingerprint, model: &ModelInfo) -> ModelPerformance {
    if hardware.best_dedicated_gpu().is_some() {
        let plan = plan_memory(hardware, model, &PlanRequest::default());
        return estimate_model_speed_for_plan(hardware, model, &plan);
    }
    estimate_ram_bandwidth_speed(hardware, model)
}

/// Computes a bandwidth-based rough speed estimate given a precomputed [`MemoryPlan`]
/// (Decision D20).
///
/// Always returns [`ModelPerformance::Estimated`] or [`ModelPerformance::Unavailable`] so an
/// estimate is never confused with a benchmarked measurement.
pub fn estimate_model_speed_for_plan(
    hardware: &HardwareFingerprint,
    model: &ModelInfo,
    plan: &MemoryPlan,
) -> ModelPerformance {
    if plan_offloads_to_dedicated_gpu(hardware, plan) {
        return ModelPerformance::Unavailable {
            reason_code: EstimateUnavailableReason::DedicatedGpuOffload,
            reason: "Cannot estimate with dedicated GPU offload; VRAM bandwidth differs from system RAM (run Optimize to measure real speed)."
                .to_owned(),
        };
    }
    estimate_ram_bandwidth_speed(hardware, model)
}

fn estimate_ram_bandwidth_speed(
    hardware: &HardwareFingerprint,
    model: &ModelInfo,
) -> ModelPerformance {
    if model.file_size_bytes == 0 {
        return ModelPerformance::Unavailable {
            reason_code: EstimateUnavailableReason::ZeroModelSize,
            reason: "Model file size is zero bytes.".to_owned(),
        };
    }

    let (Some(&speed_mts), Some(&channels)) = (
        hardware.ram.speed_mts.as_option(),
        hardware.ram.channels.as_option(),
    ) else {
        return ModelPerformance::Unavailable {
            reason_code: EstimateUnavailableReason::UnknownRamBandwidth,
            reason: "RAM speed or channel count is unknown; cannot estimate bandwidth.".to_owned(),
        };
    };

    if speed_mts == 0 || channels == 0 {
        return ModelPerformance::Unavailable {
            reason_code: EstimateUnavailableReason::UnknownRamBandwidth,
            reason: "RAM speed or channel count is zero; cannot estimate bandwidth.".to_owned(),
        };
    }

    let bytes_per_token_f64 = if model.metadata.is_moe() {
        let total_experts = model.metadata.expert_count.unwrap_or(0);
        let active_experts = model.metadata.expert_used_count;
        match active_experts {
            Some(used) if used > 0 && total_experts > 1 && used <= total_experts => {
                let expert_ratio = f64::from(used) / f64::from(total_experts);
                let active_fraction =
                    MOE_SHARED_WEIGHT_FRACTION + (1.0 - MOE_SHARED_WEIGHT_FRACTION) * expert_ratio;
                (model.file_size_bytes as f64) * active_fraction
            }
            _ => {
                return ModelPerformance::Unavailable {
                    reason_code: EstimateUnavailableReason::UnknownMoeActiveExperts,
                    reason:
                        "MoE active expert count is missing or invalid in GGUF metadata; cannot estimate."
                            .to_owned(),
                };
            }
        }
    } else {
        model.file_size_bytes as f64
    };

    if !bytes_per_token_f64.is_finite() || bytes_per_token_f64 <= 0.0 {
        return ModelPerformance::Unavailable {
            reason_code: EstimateUnavailableReason::ZeroModelSize,
            reason: "Computed active model bytes per token is invalid.".to_owned(),
        };
    }

    let theoretical_bw_bps =
        f64::from(speed_mts) * 1_000_000.0 * DDR_BYTES_PER_CHANNEL * f64::from(channels);
    let effective_bw_bps = theoretical_bw_bps * RAM_BANDWIDTH_EFFICIENCY;
    let tps = effective_bw_bps / bytes_per_token_f64;

    if !tps.is_finite() || tps <= 0.0 {
        return ModelPerformance::Unavailable {
            reason_code: EstimateUnavailableReason::UnknownRamBandwidth,
            reason: "Estimated throughput is not finite.".to_owned(),
        };
    }

    let rounded_tps = (tps * 10.0).round() / 10.0;
    let effective_bw_gbps = ((effective_bw_bps / 1_000_000_000.0) * 10.0).round() / 10.0;
    let active_bytes_per_token = bytes_per_token_f64.round().clamp(1.0, u64::MAX as f64) as u64;

    ModelPerformance::Estimated {
        tg_tokens_per_sec: rounded_tps,
        effective_bandwidth_gbps: effective_bw_gbps,
        active_bytes_per_token,
        efficiency_factor: RAM_BANDWIDTH_EFFICIENCY,
    }
}

/// Resolves performance for `model` following Decisions D15 and D20:
/// 1. Complete benchmark from `bench_cache` via `find_for_environment` -> `Measured`
/// 2. Partial benchmark from `bench_cache` via `find_for_environment` -> `Partial`
/// 3. Bandwidth formula -> `Estimated` (or `Unavailable`, including `DedicatedGpuOffload`)
pub fn resolve_model_performance(
    hardware: &HardwareFingerprint,
    model: &ModelInfo,
    bench_cache: &BenchCacheStore,
    engine_version: Option<&str>,
    engine_backends: &[String],
) -> ModelPerformance {
    resolve_model_performance_for_plan(
        hardware,
        model,
        None,
        bench_cache,
        engine_version,
        engine_backends,
    )
}

/// Resolves performance for `model` using an optional precomputed [`MemoryPlan`] (Decision D20).
pub fn resolve_model_performance_for_plan(
    hardware: &HardwareFingerprint,
    model: &ModelInfo,
    plan: Option<&MemoryPlan>,
    bench_cache: &BenchCacheStore,
    engine_version: Option<&str>,
    engine_backends: &[String],
) -> ModelPerformance {
    let lossless_key = BenchCacheKey::build_full(
        model,
        engine_version,
        engine_backends,
        hardware,
        false,
        None,
        None,
    );
    let lossy_key = BenchCacheKey::build_full(
        model,
        engine_version,
        engine_backends,
        hardware,
        true,
        None,
        None,
    );

    let same_power_matched = match (
        bench_cache.find_for_environment(&lossless_key),
        bench_cache.find_for_environment(&lossy_key),
    ) {
        (Some(a), Some(b)) => {
            if (a.complete, a.created_at_unix_ms) >= (b.complete, b.created_at_unix_ms) {
                Some(a)
            } else {
                Some(b)
            }
        }
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };

    // D19 Priority 1: complete benchmark matching the current power state.
    if let Some(entry) = same_power_matched
        && entry.complete
    {
        return ModelPerformance::Measured {
            tg_tokens_per_sec: entry.report.chosen_tg_tps,
            pp_tokens_per_sec: entry.report.chosen_pp_tps,
            goal: entry.report.selected_goal,
            is_estimated: false,
        };
    }

    // D19 Priority 2: complete benchmark from another power state (explicitly labeled, display-only).
    let other_power_matched = match (
        bench_cache.find_for_environment_any_power_state(&lossless_key),
        bench_cache.find_for_environment_any_power_state(&lossy_key),
    ) {
        (Some(a), Some(b)) => {
            if a.0.created_at_unix_ms >= b.0.created_at_unix_ms {
                Some(a)
            } else {
                Some(b)
            }
        }
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };
    if let Some((entry, power_state)) = other_power_matched {
        return ModelPerformance::MeasuredOtherPowerState {
            tg_tokens_per_sec: entry.report.chosen_tg_tps,
            pp_tokens_per_sec: entry.report.chosen_pp_tps,
            goal: entry.report.selected_goal,
            power_state: power_state.to_owned(),
        };
    }

    // D19 Priority 3: partial benchmark matching the current power state.
    if let Some(entry) = same_power_matched {
        let done = entry
            .steps_done
            .or(entry.report.steps_done)
            .unwrap_or_else(|| u32::try_from(entry.report.trials.len()).unwrap_or(0));
        let total = entry
            .steps_total
            .or(entry.report.steps_total)
            .unwrap_or(done)
            .max(done);
        return ModelPerformance::Partial {
            tg_tokens_per_sec: entry.report.chosen_tg_tps,
            pp_tokens_per_sec: entry.report.chosen_pp_tps,
            goal: entry.report.selected_goal,
            steps_done: done,
            steps_total: total,
        };
    }

    // D19 Priority 4 / D20: indicative RAM-bandwidth estimate (or Unavailable).
    match plan {
        Some(p) => estimate_model_speed_for_plan(hardware, model, p),
        None => estimate_model_speed(hardware, model),
    }
}

/// Validates a folder path for local scanning: rejects empty, too-long, control/BiDi,
/// and UNC/device paths.
pub fn validate_local_scan_path(path: &Path) -> Result<(), String> {
    let raw = path.to_string_lossy();
    if raw.trim().is_empty() {
        return Err("Folder path must not be empty.".to_owned());
    }
    if raw.len() > MAX_MODEL_PATH_LEN {
        return Err(format!(
            "Folder path exceeds maximum length of {MAX_MODEL_PATH_LEN} bytes."
        ));
    }
    if raw.chars().any(|c| c.is_control() || is_bidi_control(c)) {
        return Err("Folder path contains forbidden control characters.".to_owned());
    }
    if raw.as_ref() != raw.trim() {
        return Err("Folder path must not have leading or trailing whitespace.".to_owned());
    }
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && matches!(bytes[0], b'\\' | b'/') && matches!(bytes[1], b'\\' | b'/') {
        return Err(format!(
            "Network (UNC) or Windows device paths are not allowed: '{raw}'"
        ));
    }
    for component in Path::new(raw.as_ref()).components() {
        if let Component::Prefix(prefix) = component {
            match prefix.kind() {
                Prefix::UNC(_, _) | Prefix::VerbatimUNC(_, _) | Prefix::DeviceNS(_) => {
                    return Err(format!(
                        "Network (UNC) or Windows device paths are not allowed: '{raw}'"
                    ));
                }
                _ => {}
            }
        }
    }
    Ok(())
}

fn is_bidi_control(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
    )
}

/// Returns `true` when `meta` (obtained via `fs::symlink_metadata`) represents a symlink
/// or a Windows NTFS reparse-point directory junction.
pub fn is_symlink_or_junction(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        meta.file_type().is_symlink()
            || (meta.is_dir() && (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0)
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

/// Returns `true` if `file_name` ends with `.gguf` (case-insensitive).
fn is_gguf_filename(file_name: &str) -> bool {
    file_name.to_ascii_lowercase().ends_with(".gguf")
}

/// Returns `true` if `file_name` identifies a multimodal projector (`mmproj`) file.
fn is_mmproj_filename(file_name: &str) -> bool {
    file_name.to_ascii_lowercase().contains("mmproj")
}

/// Returns `true` if parsed metadata identifies a multimodal projector rather than a language model.
fn is_mmproj_metadata(model: &ModelInfo) -> bool {
    model
        .metadata
        .general_type
        .as_deref()
        .is_some_and(|t| t.eq_ignore_ascii_case("mmproj"))
        || model.metadata.architecture.eq_ignore_ascii_case("clip")
}

fn normalize_path_key(path: &str) -> String {
    if cfg!(windows) {
        path.replace('/', "\\").to_ascii_lowercase()
    } else {
        path.to_owned()
    }
}

fn paths_equal_for_os(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

#[derive(Debug, Clone)]
struct CandidateGgufFile {
    path: PathBuf,
    root_folder: String,
    single_file_size: u64,
    modified_unix_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct MultipartGroupKey {
    parent_key: String,
    prefix_lower: String,
    total_shards: u32,
}

/// Scans `folders` under D14 limits, reusing `scan_cache` for unchanged files and evaluating
/// fit (`planner`) + performance (`bench_cache` / `estimate_model_speed`) against `hardware`.
pub fn scan_model_folders(
    folders: &[PathBuf],
    hardware: &HardwareFingerprint,
    bench_cache: &BenchCacheStore,
    scan_cache: &mut ModelScanCacheStore,
    options: &ModelScanOptions,
    cancel: &AtomicBool,
) -> ModelScanResult {
    let started = Instant::now();
    let max_depth = options.max_depth.min(MAX_SCAN_DEPTH);
    let max_files = options.max_files.min(MAX_SCAN_FILES);

    let folder_strings: Vec<String> = folders
        .iter()
        .take(MAX_MODEL_FOLDERS)
        .map(|p| p.to_string_lossy().into_owned())
        .collect();

    let mut folder_errors: Vec<FolderScanError> = Vec::new();
    let mut warnings: Vec<ModelScanWarning> = Vec::new();
    let mut discovered_files: Vec<CandidateGgufFile> = Vec::new();
    let mut seen_file_keys: HashSet<String> = HashSet::new();
    let mut seen_dir_keys: HashSet<String> = HashSet::new();
    let mut visited_entries: usize = 0;
    let mut cancelled = false;
    let mut timed_out = false;
    let mut truncated_file_limit = false;

    for root in folders.iter().take(MAX_MODEL_FOLDERS) {
        if cancel.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }
        if started.elapsed() >= options.timeout {
            timed_out = true;
            break;
        }
        let root_str = root.to_string_lossy().into_owned();
        if let Err(reason) = validate_local_scan_path(root) {
            folder_errors.push(FolderScanError {
                folder: root_str,
                code: FolderScanErrorCode::InvalidPath,
                message: reason,
            });
            continue;
        }

        let root_meta = match fs::symlink_metadata(root) {
            Ok(meta) => meta,
            Err(err) => {
                let code = match err.kind() {
                    std::io::ErrorKind::NotFound => FolderScanErrorCode::NotFound,
                    std::io::ErrorKind::PermissionDenied => FolderScanErrorCode::PermissionDenied,
                    _ => FolderScanErrorCode::ReadFailed,
                };
                folder_errors.push(FolderScanError {
                    folder: root_str,
                    code,
                    message: format!("Cannot access folder: {err}"),
                });
                continue;
            }
        };

        if is_symlink_or_junction(&root_meta) {
            folder_errors.push(FolderScanError {
                folder: root_str,
                code: FolderScanErrorCode::SymlinkRejected,
                message: "Symbolic links and directory junctions are skipped for safety."
                    .to_owned(),
            });
            continue;
        }

        if !root_meta.is_dir() {
            folder_errors.push(FolderScanError {
                folder: root_str,
                code: FolderScanErrorCode::NotDirectory,
                message: "Configured path is not a directory.".to_owned(),
            });
            continue;
        }

        let mut stack: Vec<(PathBuf, usize)> = vec![(root.clone(), 0)];
        while let Some((dir, depth)) = stack.pop() {
            if cancel.load(Ordering::Relaxed) {
                cancelled = true;
                break;
            }
            if started.elapsed() >= options.timeout {
                timed_out = true;
                break;
            }

            let canonical_dir = fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
            let dir_key = normalize_path_key(&canonical_dir.to_string_lossy());
            if !seen_dir_keys.insert(dir_key) {
                continue;
            }

            let read_dir = match fs::read_dir(&dir) {
                Ok(rd) => rd,
                Err(err) => {
                    if depth == 0 {
                        let code = match err.kind() {
                            std::io::ErrorKind::PermissionDenied => {
                                FolderScanErrorCode::PermissionDenied
                            }
                            std::io::ErrorKind::NotFound => FolderScanErrorCode::NotFound,
                            _ => FolderScanErrorCode::ReadFailed,
                        };
                        folder_errors.push(FolderScanError {
                            folder: root_str.clone(),
                            code,
                            message: format!("Cannot read folder: {err}"),
                        });
                    } else if warnings.len() < MAX_SCAN_WARNINGS {
                        warnings.push(ModelScanWarning {
                            path: dir.to_string_lossy().into_owned(),
                            message: format!("Skipped unreadable subdirectory: {err}"),
                        });
                    }
                    continue;
                }
            };

            let mut children: Vec<PathBuf> = Vec::new();
            for entry_res in read_dir {
                if cancel.load(Ordering::Relaxed) {
                    cancelled = true;
                    break;
                }
                if started.elapsed() >= options.timeout {
                    timed_out = true;
                    break;
                }
                visited_entries = visited_entries.saturating_add(1);
                if visited_entries > MAX_SCAN_VISITED_ENTRIES {
                    truncated_file_limit = true;
                    break;
                }
                match entry_res {
                    Ok(entry) => children.push(entry.path()),
                    Err(err) => {
                        if warnings.len() < MAX_SCAN_WARNINGS {
                            warnings.push(ModelScanWarning {
                                path: dir.to_string_lossy().into_owned(),
                                message: format!("Skipped unreadable directory entry: {err}"),
                            });
                        }
                    }
                }
            }
            if cancelled || timed_out || truncated_file_limit {
                break;
            }

            children.sort();
            for child_path in children {
                if discovered_files.len() >= max_files {
                    truncated_file_limit = true;
                    break;
                }
                if validate_local_scan_path(&child_path).is_err() {
                    continue;
                }
                let Ok(meta) = fs::symlink_metadata(&child_path) else {
                    continue;
                };
                if is_symlink_or_junction(&meta) {
                    continue;
                }
                if meta.is_dir() {
                    if depth < max_depth {
                        stack.push((child_path, depth.saturating_add(1)));
                    }
                    continue;
                }
                if !meta.is_file() {
                    continue;
                }
                let Some(file_name) = child_path.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                if !is_gguf_filename(file_name) || is_mmproj_filename(file_name) {
                    continue;
                }
                let file_len = meta.len();
                if file_len == 0 {
                    continue;
                }

                let canonical_file =
                    fs::canonicalize(&child_path).unwrap_or_else(|_| child_path.clone());
                let file_key = normalize_path_key(&canonical_file.to_string_lossy());
                if !seen_file_keys.insert(file_key) {
                    continue;
                }

                let modified_unix_secs = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0);

                discovered_files.push(CandidateGgufFile {
                    path: child_path,
                    root_folder: root_str.clone(),
                    single_file_size: file_len,
                    modified_unix_secs,
                });
            }

            if truncated_file_limit {
                break;
            }
        }
    }

    let scanned_files = discovered_files.len();

    // Group multipart shards (`<prefix>-<NNNNN>-of-<MMMMM>.gguf`) so each split model is
    // parsed and displayed only once, preferring the lowest shard index (normally 00001).
    let mut multipart_groups: BTreeMap<MultipartGroupKey, Vec<(u32, CandidateGgufFile)>> =
        BTreeMap::new();
    let mut single_candidates: Vec<CandidateGgufFile> = Vec::new();

    for cand in discovered_files {
        let split_match = cand
            .path
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(|name| {
                parse_split_gguf_filename(name)
                    .filter(|parts| parts.total > 1)
                    .map(|parts| (parts.prefix.to_ascii_lowercase(), parts.index, parts.total))
            });

        if let Some((prefix_lower, shard_idx, total_shards)) = split_match {
            let parent = cand.path.parent().unwrap_or_else(|| Path::new(""));
            let canonical_parent =
                fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf());
            let key = MultipartGroupKey {
                parent_key: normalize_path_key(&canonical_parent.to_string_lossy()),
                prefix_lower,
                total_shards,
            };
            multipart_groups
                .entry(key)
                .or_default()
                .push((shard_idx, cand));
        } else {
            single_candidates.push(cand);
        }
    }

    struct PrimaryCandidate {
        file: CandidateGgufFile,
        multipart_group: Option<(u32, u32, u64)>,
    }

    let mut primary_candidates: Vec<PrimaryCandidate> = Vec::new();
    for cand in single_candidates {
        primary_candidates.push(PrimaryCandidate {
            file: cand,
            multipart_group: None,
        });
    }
    for (group_key, mut shards) in multipart_groups {
        shards.sort_by_key(|(idx, _)| *idx);
        let mut group_size_sum: u64 = 0;
        for (_, shard) in &shards {
            group_size_sum = group_size_sum.saturating_add(shard.single_file_size);
        }
        let found_count = u32::try_from(shards.len()).unwrap_or(u32::MAX);
        if let Some((_, first)) = shards.into_iter().next() {
            primary_candidates.push(PrimaryCandidate {
                file: first,
                multipart_group: Some((found_count, group_key.total_shards, group_size_sum)),
            });
        }
    }

    let mut models: Vec<ModelEntry> = Vec::new();
    let mut seen_entry_paths: HashMap<String, usize> = HashMap::new();

    for PrimaryCandidate {
        file: cand,
        multipart_group: group_info,
    } in primary_candidates
    {
        if cancel.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }
        if started.elapsed() >= options.timeout {
            timed_out = true;
            break;
        }

        let path_str = cand.path.to_string_lossy().into_owned();
        let mut model_info = if let Some(cached) =
            scan_cache.get(&path_str, cand.single_file_size, cand.modified_unix_secs)
        {
            let mut info = cached.clone();
            if let Some(total_splits) = info.metadata.split_count.filter(|&c| c > 1) {
                let (agg_size, found, missing) =
                    aggregate_split_gguf_sizes(&cand.path, cand.single_file_size, total_splits);
                info.file_size_bytes = agg_size;
                info.split_files_found = Some(found);
                info.split_files_missing = Some(missing);
            }
            info
        } else {
            match read_model_info(&cand.path) {
                Ok(info) => {
                    scan_cache.upsert(
                        path_str.clone(),
                        cand.single_file_size,
                        cand.modified_unix_secs,
                        info.clone(),
                    );
                    info
                }
                Err(err) => {
                    if warnings.len() < MAX_SCAN_WARNINGS {
                        warnings.push(ModelScanWarning {
                            path: path_str,
                            message: format!("Skipped unreadable or invalid GGUF file: {err}"),
                        });
                    }
                    continue;
                }
            }
        };

        if is_mmproj_metadata(&model_info) {
            continue;
        }

        // Reconcile multipart stats if the split group was detected by filename pattern.
        if let Some((found_in_group, expected_total, group_bytes)) = group_info {
            let expected = model_info
                .metadata
                .split_count
                .filter(|&c| c > 1)
                .unwrap_or(expected_total);
            let found = model_info.split_files_found.unwrap_or(found_in_group);
            let missing = model_info
                .split_files_missing
                .unwrap_or_else(|| expected.saturating_sub(found));
            if model_info.file_size_bytes < group_bytes {
                model_info.file_size_bytes = group_bytes;
            }
            model_info.split_files_found = Some(found);
            model_info.split_files_missing = Some(missing);
        }

        let entry = build_model_entry(
            &model_info,
            &cand.root_folder,
            cand.modified_unix_secs,
            hardware,
            bench_cache,
            options.engine_version.as_deref(),
            &options.engine_backends,
        );

        let key = normalize_path_key(&entry.path);
        if let std::collections::hash_map::Entry::Vacant(slot) = seen_entry_paths.entry(key) {
            slot.insert(models.len());
            models.push(entry);
        }
    }

    models.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.path.cmp(&b.path))
    });

    ModelScanResult {
        folders: folder_strings,
        models,
        folder_errors,
        warnings,
        scanned_files,
        cancelled,
        timed_out,
        truncated_file_limit,
        scanned_at_unix_ms: now_unix_ms(),
    }
}

fn build_model_entry(
    model: &ModelInfo,
    root_folder: &str,
    modified_unix_secs: u64,
    hardware: &HardwareFingerprint,
    bench_cache: &BenchCacheStore,
    engine_version: Option<&str>,
    engine_backends: &[String],
) -> ModelEntry {
    let plan = plan_memory(hardware, model, &PlanRequest::default());
    let performance = resolve_model_performance_for_plan(
        hardware,
        model,
        Some(&plan),
        bench_cache,
        engine_version,
        engine_backends,
    );

    let path_obj = Path::new(&model.path);
    let file_name = path_obj
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(&model.path)
        .to_owned();
    let fallback_stem = path_obj
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(&file_name)
        .to_owned();
    let name = model
        .metadata
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or(fallback_stem);

    let architecture_kind = if let Some(experts) = model.metadata.expert_count.filter(|&c| c > 1) {
        ModelArchitectureKind::Moe {
            expert_count: experts,
            expert_used_count: model.metadata.expert_used_count,
        }
    } else {
        ModelArchitectureKind::Dense
    };

    let multipart = match (
        model.metadata.split_count.filter(|&c| c > 1),
        model.split_files_found,
        model.split_files_missing,
    ) {
        (Some(expected), Some(found), Some(missing)) => {
            if missing == 0 && found >= expected {
                MultipartStatus::Complete { shards: expected }
            } else {
                MultipartStatus::Incomplete {
                    found,
                    expected,
                    missing,
                }
            }
        }
        (Some(expected), _, _) => MultipartStatus::Incomplete {
            found: 1,
            expected,
            missing: expected.saturating_sub(1),
        },
        _ => MultipartStatus::SingleFile,
    };

    ModelEntry {
        path: model.path.clone(),
        folder: root_folder.to_owned(),
        name,
        file_name,
        total_size_bytes: model.file_size_bytes,
        fast_hash: model.fast_hash.clone(),
        architecture: model.metadata.architecture.clone(),
        quantization: model.metadata.quantization,
        quantization_label: model.metadata.quantization.display_name(),
        parameter_label: model.metadata.size_label.clone(),
        architecture_kind,
        max_context_tokens: model.metadata.context_length,
        fit_max_context_tokens: plan.max_context_tokens,
        multipart,
        fit_status: plan.status,
        fits: plan.fits,
        performance,
        modified_unix_secs,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine_config::EngineConfig;
    use crate::gguf::{GgufFixtureBuilder, GgufMetadata, MODEL_SCHEMA_V1};
    use crate::hardware::{
        CpuInfo, Detected, GpuInfo, GpuKind, GpuSource, HARDWARE_SCHEMA_V1, OsInfo, PowerState,
        RamInfo,
    };
    use crate::tuner::{BenchMeasurement, TUNER_REPORT_SCHEMA_V2, TunerReport};

    fn test_hardware(speed_mts: Option<u32>, channels: Option<u8>) -> HardwareFingerprint {
        HardwareFingerprint {
            schema: HARDWARE_SCHEMA_V1.to_owned(),
            cpu: CpuInfo {
                model: Detected::known("AMD Ryzen 5 7530U with Radeon Graphics".to_owned()),
                arch: "x86_64".to_owned(),
                physical_cores: Detected::known(6),
                logical_cores: Detected::known(12),
                instruction_sets: vec!["avx2".to_owned(), "fma".to_owned()],
            },
            ram: RamInfo {
                total_bytes: Detected::known(32 * 1024 * 1024 * 1024),
                available_bytes: Detected::known(16 * 1024 * 1024 * 1024),
                speed_mts: match speed_mts {
                    Some(v) => Detected::known(v),
                    None => Detected::unknown("SMBIOS speed unavailable"),
                },
                channels: match channels {
                    Some(v) => Detected::known(v),
                    None => Detected::unknown("SMBIOS channels unavailable"),
                },
                memory_type: Detected::known("DDR4".to_owned()),
                module_count: Detected::known(2),
            },
            gpus: vec![GpuInfo {
                name: "AMD Radeon (TM) Graphics".to_owned(),
                vendor: Some("AMD".to_owned()),
                kind: GpuKind::Integrated,
                vram_total_bytes: Detected::known(2 * 1024 * 1024 * 1024),
                vram_free_bytes: Detected::unknown("unprobed"),
                shared_memory_bytes: Detected::known(15 * 1024 * 1024 * 1024),
                backend: Detected::known("vulkan".to_owned()),
                engine_device_id: Some("Vulkan0".to_owned()),
                source: GpuSource::Merged,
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

    fn make_synthetic_model(
        name: &str,
        size_bytes: u64,
        quant: QuantizationType,
        expert_count: Option<u32>,
        expert_used_count: Option<u32>,
    ) -> ModelInfo {
        ModelInfo {
            schema: MODEL_SCHEMA_V1.to_owned(),
            path: format!("C:\\models\\{name}.gguf"),
            file_size_bytes: size_bytes,
            fast_hash: format!("hash_{name}"),
            metadata: GgufMetadata {
                version: 3,
                tensor_count: 255,
                metadata_kv_count: 30,
                architecture: if expert_count.is_some() {
                    "gpt-oss".to_owned()
                } else {
                    "llama".to_owned()
                },
                name: Some(name.to_owned()),
                size_label: Some("3B".to_owned()),
                general_type: Some("model".to_owned()),
                file_type: Some(15),
                quantization: quant,
                quantization_version: Some(2),
                n_layer: 28,
                n_embd: 3072,
                n_head: 24,
                n_head_kv: 8,
                key_length: Some(128),
                value_length: Some(128),
                context_length: 131072,
                sliding_window: None,
                expert_count,
                expert_used_count,
                split_count: None,
                split_no: None,
            },
            split_files_found: None,
            split_files_missing: None,
        }
    }

    fn sample_gguf_bytes(name: &str, size_label: &str, split_count: Option<u32>) -> Vec<u8> {
        let mut b = GgufFixtureBuilder::new()
            .string("general.architecture", "llama")
            .string("general.name", name)
            .string("general.size_label", size_label)
            .string("general.type", "model")
            .u32("general.file_type", 15)
            .u32("llama.block_count", 28)
            .u32("llama.embedding_length", 3072)
            .u32("llama.attention.head_count", 24)
            .u32("llama.attention.head_count_kv", 8)
            .u32("llama.context_length", 131072);
        if let Some(sc) = split_count {
            b = b.u32("split.count", sc).u32("split.no", 0);
        }
        b.build()
    }

    fn make_report_for_model(
        hw: &HardwareFingerprint,
        model: &ModelInfo,
        key: &BenchCacheKey,
        tg: f64,
        pp: f64,
        complete: bool,
    ) -> TunerReport {
        let cfg = EngineConfig::new(&model.path);
        let meas = BenchMeasurement {
            pp_tokens_per_sec: pp,
            tg_tokens_per_sec: tg,
            pp_samples: vec![pp],
            tg_samples: vec![tg],
            repetitions: 3,
            n_prompt: 512,
            n_gen: 128,
            warmup_discarded: true,
            elapsed_ms: 1000,
            throttling_detected: false,
            build_number: Some(13091),
            build_commit: None,
            backends: Some("Vulkan".to_owned()),
        };
        let profiles =
            crate::tuner::generate_three_profiles(hw, model, None, None, &cfg, &meas, &[]);
        TunerReport {
            schema: TUNER_REPORT_SCHEMA_V2.to_owned(),
            cache_key: key.clone(),
            cache_key_digest: key.digest(),
            from_cache: false,
            completed: complete,
            budget_exhausted: !complete,
            steps_done: Some(if complete { 12 } else { 7 }),
            steps_total: Some(12),
            saved_to_cache: true,
            selected_goal: OptimizationGoal::Fast,
            model_name: model
                .metadata
                .name
                .clone()
                .unwrap_or_else(|| "Model".to_owned()),
            quantization: model.metadata.quantization.display_name(),
            engine_version: Some("1.1.1-dev (build 13091)".to_owned()),
            power_state: Some(PowerState::Ac),
            extended_thermal_test: false,
            throttling_detected: false,
            elapsed_ms: 1000,
            defaults_config: None,
            defaults_pp_tps: None,
            defaults_tg_tps: None,
            baseline_config: cfg.clone(),
            baseline_pp_tps: pp,
            baseline_tg_tps: tg,
            chosen_config: cfg,
            chosen_pp_tps: pp,
            chosen_tg_tps: tg,
            tg_improvement_percent: 0.0,
            pp_improvement_percent: 0.0,
            tg_delta_vs_defaults_percent: None,
            pp_delta_vs_defaults_percent: None,
            tg_delta_vs_heuristic_percent: 0.0,
            pp_delta_vs_heuristic_percent: 0.0,
            defaults_were_already_best: false,
            heuristic_was_already_best: true,
            profiles,
            trials: Vec::new(),
            alternatives: Vec::new(),
            warnings: Vec::new(),
        }
    }

    #[test]
    fn speed_estimation_matches_calibrated_dense_and_moe_baselines_within_tolerance() {
        let hw = test_hardware(Some(3200), Some(2));

        // Calibration point 1: Llama 3.2 3B Q4_K_M (2,019,377,696 bytes, dense) -> ~20 tok/s measured
        let llama_3b = make_synthetic_model(
            "Llama 3.2 3B",
            2_019_377_696,
            QuantizationType::Q4KM,
            None,
            None,
        );
        let est_3b = estimate_model_speed(&hw, &llama_3b);
        assert!(est_3b.is_estimated(), "estimate must be explicitly tagged");
        match est_3b {
            ModelPerformance::Estimated {
                tg_tokens_per_sec,
                effective_bandwidth_gbps,
                ..
            } => {
                assert!(
                    (tg_tokens_per_sec - 20.0).abs() <= 1.5,
                    "expected ~20.0 tok/s (+/- 1.5), got {tg_tokens_per_sec}"
                );
                assert!(
                    (effective_bandwidth_gbps - 40.4).abs() <= 0.2,
                    "expected ~40.4 GB/s effective bandwidth, got {effective_bandwidth_gbps}"
                );
            }
            other => panic!("expected Estimated variant, got {other:?}"),
        }

        // Calibration point 2: gpt-oss-20b MXFP4 (12,109,566,624 bytes, MoE 4/32) -> ~13 tok/s measured (-ngl 0)
        let gpt_oss = make_synthetic_model(
            "gpt-oss-20b",
            12_109_566_624,
            QuantizationType::Mxfp4Moe,
            Some(32),
            Some(4),
        );
        let est_moe = estimate_model_speed(&hw, &gpt_oss);
        assert!(
            est_moe.is_estimated(),
            "MoE estimate must be explicitly tagged"
        );
        match est_moe {
            ModelPerformance::Estimated {
                tg_tokens_per_sec, ..
            } => {
                assert!(
                    (tg_tokens_per_sec - 13.0).abs() <= 1.5,
                    "expected ~13.0 tok/s (+/- 1.5), got {tg_tokens_per_sec}"
                );
            }
            other => panic!("expected Estimated variant, got {other:?}"),
        }
    }

    #[test]
    fn speed_estimation_returns_unavailable_when_ram_or_moe_experts_unknown() {
        let llama_3b = make_synthetic_model(
            "Llama 3.2 3B",
            2_019_377_696,
            QuantizationType::Q4KM,
            None,
            None,
        );

        let no_speed = test_hardware(None, Some(2));
        assert!(matches!(
            estimate_model_speed(&no_speed, &llama_3b),
            ModelPerformance::Unavailable {
                reason_code: EstimateUnavailableReason::UnknownRamBandwidth,
                ..
            }
        ));

        let no_channels = test_hardware(Some(3200), None);
        assert!(matches!(
            estimate_model_speed(&no_channels, &llama_3b),
            ModelPerformance::Unavailable {
                reason_code: EstimateUnavailableReason::UnknownRamBandwidth,
                ..
            }
        ));

        let hw = test_hardware(Some(3200), Some(2));
        let moe_missing_active = make_synthetic_model(
            "MoE Unknown Active",
            12_000_000_000,
            QuantizationType::Q4KM,
            Some(32),
            None,
        );
        assert!(matches!(
            estimate_model_speed(&hw, &moe_missing_active),
            ModelPerformance::Unavailable {
                reason_code: EstimateUnavailableReason::UnknownMoeActiveExperts,
                ..
            }
        ));
    }

    #[test]
    fn e6_02_dedicated_gpu_offload_returns_unavailable_while_cpu_and_igpu_estimate() {
        let mut dedicated_hw = test_hardware(Some(3200), Some(2));
        dedicated_hw.gpus = vec![GpuInfo {
            name: "NVIDIA GeForce RTX 4070".to_owned(),
            vendor: Some("NVIDIA".to_owned()),
            kind: GpuKind::Dedicated,
            vram_total_bytes: Detected::known(12 * 1024 * 1024 * 1024),
            vram_free_bytes: Detected::known(11 * 1024 * 1024 * 1024),
            shared_memory_bytes: Detected::unknown("dedicated"),
            backend: Detected::known("cuda".to_owned()),
            engine_device_id: Some("CUDA0".to_owned()),
            source: GpuSource::Merged,
        }];
        let llama_3b = make_synthetic_model(
            "Llama 3.2 3B",
            2_019_377_696,
            QuantizationType::Q4KM,
            None,
            None,
        );
        let plan = plan_memory(&dedicated_hw, &llama_3b, &PlanRequest::default());
        assert!(
            plan.vram.as_ref().is_some_and(|v| v.layers_offloaded > 0),
            "test fixture must offload layers to dedicated GPU"
        );
        let perf = estimate_model_speed(&dedicated_hw, &llama_3b);
        assert!(
            matches!(
                perf,
                ModelPerformance::Unavailable {
                    reason_code: EstimateUnavailableReason::DedicatedGpuOffload,
                    ..
                }
            ),
            "dedicated GPU offload must return Unavailable(DedicatedGpuOffload), got: {perf:?}"
        );
        let perf_for_plan = estimate_model_speed_for_plan(&dedicated_hw, &llama_3b, &plan);
        assert!(matches!(
            perf_for_plan,
            ModelPerformance::Unavailable {
                reason_code: EstimateUnavailableReason::DedicatedGpuOffload,
                ..
            }
        ));

        // When forced to CPU-only (-ngl 0) even on a dedicated GPU host, weights stay in RAM -> estimates.
        let cpu_only_plan = crate::planner::plan_memory_with_overrides(
            &dedicated_hw,
            &llama_3b,
            &PlanRequest::default(),
            Some(0),
            None,
        );
        assert!(
            estimate_model_speed_for_plan(&dedicated_hw, &llama_3b, &cpu_only_plan).is_estimated(),
            "zero offloaded layers on dedicated GPU host still reads weights from RAM"
        );

        // Integrated GPU (shared memory) keeps calibrated ~20 tok/s (3B) and ~13 tok/s (20B MoE).
        let igpu_hw = test_hardware(Some(3200), Some(2));
        let gpt_oss = make_synthetic_model(
            "gpt-oss-20b",
            12_109_566_624,
            QuantizationType::Mxfp4Moe,
            Some(32),
            Some(4),
        );
        match estimate_model_speed(&igpu_hw, &llama_3b) {
            ModelPerformance::Estimated {
                tg_tokens_per_sec, ..
            } => assert!(
                (tg_tokens_per_sec - 20.0).abs() <= 1.5,
                "iGPU 3B estimate drifted: {tg_tokens_per_sec}"
            ),
            other => panic!("expected Estimated for iGPU 3B, got {other:?}"),
        }
        match estimate_model_speed(&igpu_hw, &gpt_oss) {
            ModelPerformance::Estimated {
                tg_tokens_per_sec, ..
            } => assert!(
                (tg_tokens_per_sec - 13.0).abs() <= 1.5,
                "iGPU 20B MoE estimate drifted: {tg_tokens_per_sec}"
            ),
            other => panic!("expected Estimated for iGPU 20B MoE, got {other:?}"),
        }

        // CPU-only host (no GPUs) keeps the exact same calibrated estimates.
        let mut cpu_hw = test_hardware(Some(3200), Some(2));
        cpu_hw.gpus.clear();
        match estimate_model_speed(&cpu_hw, &llama_3b) {
            ModelPerformance::Estimated {
                tg_tokens_per_sec, ..
            } => assert!(
                (tg_tokens_per_sec - 20.0).abs() <= 1.5,
                "CPU-only 3B estimate drifted: {tg_tokens_per_sec}"
            ),
            other => panic!("expected Estimated for CPU-only 3B, got {other:?}"),
        }
        match estimate_model_speed(&cpu_hw, &gpt_oss) {
            ModelPerformance::Estimated {
                tg_tokens_per_sec, ..
            } => assert!(
                (tg_tokens_per_sec - 13.0).abs() <= 1.5,
                "CPU-only 20B MoE estimate drifted: {tg_tokens_per_sec}"
            ),
            other => panic!("expected Estimated for CPU-only 20B MoE, got {other:?}"),
        }
    }

    #[test]
    fn resolve_model_performance_prefers_measured_over_partial_over_estimated() {
        let hw = test_hardware(Some(3200), Some(2));
        let model = make_synthetic_model(
            "Llama 3.2 3B",
            2_019_377_696,
            QuantizationType::Q4KM,
            None,
            None,
        );
        let backends = vec!["vulkan".to_owned()];
        let ver = Some("1.1.1-dev (build 13091)");

        // Empty cache -> Estimated
        let mut cache = BenchCacheStore::new();
        let perf_est = resolve_model_performance(&hw, &model, &cache, ver, &backends);
        assert!(matches!(perf_est, ModelPerformance::Estimated { .. }));
        assert!(perf_est.is_estimated());

        // Partial cache entry -> Partial (clearly tagged with steps_done/steps_total)
        let partial_key = BenchCacheKey::build_full(
            &model,
            ver,
            &backends,
            &hw,
            false,
            Some(OptimizationGoal::Fast),
            None,
        );
        let partial_rep = make_report_for_model(&hw, &model, &partial_key, 19.2, 120.0, false);
        cache.upsert(partial_key.clone(), partial_rep);
        let perf_partial = resolve_model_performance(&hw, &model, &cache, ver, &backends);
        assert!(matches!(
            perf_partial,
            ModelPerformance::Partial {
                tg_tokens_per_sec,
                steps_done: 7,
                steps_total: 12,
                ..
            } if (tg_tokens_per_sec - 19.2).abs() < 0.01
        ));

        // Complete cache entry -> Measured (replaces Partial)
        let full_rep = make_report_for_model(&hw, &model, &partial_key, 20.4, 126.5, true);
        cache.upsert(partial_key, full_rep);
        let perf_measured = resolve_model_performance(&hw, &model, &cache, ver, &backends);
        assert!(matches!(
            perf_measured,
            ModelPerformance::Measured {
                tg_tokens_per_sec,
                is_estimated: false,
                ..
            } if (tg_tokens_per_sec - 20.4).abs() < 0.01
        ));
    }

    #[test]
    fn e6_03_cross_power_state_measured_takes_precedence_over_partial_and_estimated() {
        let hw_ac = test_hardware(Some(3200), Some(2));
        let mut hw_battery = test_hardware(Some(3200), Some(2));
        hw_battery.power = Detected::known(PowerState::Battery);

        let model = make_synthetic_model(
            "Llama 3.2 3B",
            2_019_377_696,
            QuantizationType::Q4KM,
            None,
            None,
        );
        let backends = vec!["vulkan".to_owned()];
        let ver = Some("1.1.1-dev (build 13091)");

        let mut cache = BenchCacheStore::new();
        let battery_key = BenchCacheKey::build_full(
            &model,
            ver,
            &backends,
            &hw_battery,
            false,
            Some(OptimizationGoal::Fast),
            None,
        );
        let battery_rep =
            make_report_for_model(&hw_battery, &model, &battery_key, 19.9, 121.0, true);
        cache.upsert(battery_key, battery_rep);

        // 1. Query on AC power with only a complete battery measurement -> MeasuredOtherPowerState("battery").
        let perf_on_ac = resolve_model_performance(&hw_ac, &model, &cache, ver, &backends);
        assert!(
            matches!(
                &perf_on_ac,
                ModelPerformance::MeasuredOtherPowerState {
                    tg_tokens_per_sec,
                    power_state,
                    ..
                } if (*tg_tokens_per_sec - 19.9).abs() < 0.01 && power_state == "battery"
            ),
            "complete battery benchmark must resolve as MeasuredOtherPowerState(battery) on AC, got: {perf_on_ac:?}"
        );
        assert_eq!(perf_on_ac.tg_tokens_per_sec(), Some(19.9));
        assert!(!perf_on_ac.is_estimated());

        // Exact lookup (used for profile hydration) MUST NOT return the battery entry when on AC.
        let ac_key = BenchCacheKey::build_full(
            &model,
            ver,
            &backends,
            &hw_ac,
            false,
            Some(OptimizationGoal::Fast),
            None,
        );
        assert!(
            cache.find_for_environment(&ac_key).is_none(),
            "exact find_for_environment must still require matching power_state for profile hydration"
        );

        // 2. Adding a partial entry in AC still prefers the complete battery measurement (D19 order).
        let partial_ac_rep = make_report_for_model(&hw_ac, &model, &ac_key, 18.5, 110.0, false);
        cache.upsert(ac_key.clone(), partial_ac_rep);
        let perf_with_partial_ac =
            resolve_model_performance(&hw_ac, &model, &cache, ver, &backends);
        assert!(
            matches!(
                &perf_with_partial_ac,
                ModelPerformance::MeasuredOtherPowerState {
                    power_state,
                    ..
                } if power_state == "battery"
            ),
            "D19: complete other-power-state measurement must beat partial same-power-state, got: {perf_with_partial_ac:?}"
        );

        // 3. Adding a complete entry in AC prefers the exact same-power-state Measured entry.
        let complete_ac_rep = make_report_for_model(&hw_ac, &model, &ac_key, 21.4, 130.0, true);
        cache.upsert(ac_key, complete_ac_rep);
        let perf_exact_ac = resolve_model_performance(&hw_ac, &model, &cache, ver, &backends);
        assert!(
            matches!(
                &perf_exact_ac,
                ModelPerformance::Measured {
                    tg_tokens_per_sec,
                    ..
                } if (*tg_tokens_per_sec - 21.4).abs() < 0.01
            ),
            "exact complete AC entry must beat battery entry on AC, got: {perf_exact_ac:?}"
        );

        // 4. A partial-only entry in another power state is NOT returned by find_for_environment_any_power_state.
        let mut partial_only_cache = BenchCacheStore::new();
        let battery_partial_key = BenchCacheKey::build_full(
            &model,
            ver,
            &backends,
            &hw_battery,
            false,
            Some(OptimizationGoal::Fast),
            None,
        );
        let battery_partial_rep = make_report_for_model(
            &hw_battery,
            &model,
            &battery_partial_key,
            17.0,
            100.0,
            false,
        );
        partial_only_cache.upsert(battery_partial_key, battery_partial_rep);
        let perf_ignore_other_partial =
            resolve_model_performance(&hw_ac, &model, &partial_only_cache, ver, &backends);
        assert!(
            perf_ignore_other_partial.is_estimated(),
            "partial other-power-state entry must not be promoted as complete, got: {perf_ignore_other_partial:?}"
        );
    }

    #[test]
    fn scanner_enforces_d14_filters_depth_multipart_corrupt_unc_and_cache() {
        let root =
            std::env::temp_dir().join(format!("speedia_models_scan_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("create root");

        // Valid single model at depth 0
        let single_path = root.join("llama-3b-Q4_K_M.gguf");
        fs::write(&single_path, sample_gguf_bytes("Llama 3B", "3B", None)).expect("write single");

        // Multipart split model (2 shards -> must appear ONCE with summed bytes)
        let shard1 = root.join("big-model-00001-of-00002.gguf");
        let shard2 = root.join("big-model-00002-of-00002.gguf");
        let shard1_bytes = sample_gguf_bytes("Big Split Model", "70B", Some(2));
        let shard2_bytes = vec![0xAB_u8; 512];
        let expected_split_size = (shard1_bytes.len() + shard2_bytes.len()) as u64;
        fs::write(&shard1, &shard1_bytes).expect("write shard1");
        fs::write(&shard2, &shard2_bytes).expect("write shard2");

        // Ignored files: mmproj, 0-byte, non-gguf, corrupt gguf
        fs::write(
            root.join("mmproj-model-f16.gguf"),
            sample_gguf_bytes("Projector", "1B", None),
        )
        .expect("write mmproj");
        fs::write(root.join("empty.gguf"), b"").expect("write empty");
        fs::write(root.join("readme.txt"), b"hello").expect("write txt");
        fs::write(root.join("corrupt.gguf"), b"NOT_GGUF_DATA").expect("write corrupt");

        // Depth 3 included, depth 4 excluded
        let d3 = root.join("d1").join("d2").join("d3");
        let d4 = d3.join("d4");
        fs::create_dir_all(&d4).expect("create nested");
        fs::write(
            d3.join("nested-d3.gguf"),
            sample_gguf_bytes("Depth Three", "1B", None),
        )
        .expect("write d3");
        fs::write(
            d4.join("nested-d4.gguf"),
            sample_gguf_bytes("Depth Four Too Deep", "1B", None),
        )
        .expect("write d4");

        // Windows directory junction pointing to another dir with a GGUF -> must NOT be followed
        let outside = std::env::temp_dir().join(format!(
            "speedia_models_junction_target_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&outside);
        fs::create_dir_all(&outside).expect("create outside");
        fs::write(
            outside.join("escaped.gguf"),
            sample_gguf_bytes("Escaped Model", "8B", None),
        )
        .expect("write escaped");
        #[cfg(windows)]
        {
            let junction_path = root.join("linked_dir");
            let _ = std::process::Command::new("cmd")
                .args([
                    "/C",
                    "mklink",
                    "/J",
                    &junction_path.to_string_lossy(),
                    &outside.to_string_lossy(),
                ])
                .output();
        }
        #[cfg(unix)]
        {
            let link_path = root.join("linked_dir");
            let _ = std::os::unix::fs::symlink(&outside, &link_path);
        }

        let hw = test_hardware(Some(3200), Some(2));
        let bench_cache = BenchCacheStore::new();
        let mut scan_cache = ModelScanCacheStore::new();
        let cancel = AtomicBool::new(false);

        let unc_folder = PathBuf::from(r"\\server\share\models");
        let missing_folder = root.join("does_not_exist");
        let result = scan_model_folders(
            &[root.clone(), unc_folder, missing_folder],
            &hw,
            &bench_cache,
            &mut scan_cache,
            &ModelScanOptions::default(),
            &cancel,
        );

        assert!(!result.cancelled);
        assert!(!result.timed_out);
        assert_eq!(result.folder_errors.len(), 2);
        assert!(
            result
                .folder_errors
                .iter()
                .any(|e| e.code == FolderScanErrorCode::InvalidPath)
        );
        assert!(
            result
                .folder_errors
                .iter()
                .any(|e| e.code == FolderScanErrorCode::NotFound)
        );
        assert!(
            result
                .warnings
                .iter()
                .any(|w| w.path.ends_with("corrupt.gguf")),
            "corrupt gguf should produce warning without breaking scan"
        );

        let names: Vec<&str> = result.models.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, vec!["Big Split Model", "Depth Three", "Llama 3B"]);

        let split = result
            .models
            .iter()
            .find(|m| m.name == "Big Split Model")
            .expect("split entry");
        assert_eq!(split.total_size_bytes, expected_split_size);
        assert_eq!(split.multipart, MultipartStatus::Complete { shards: 2 });
        assert_eq!(split.parameter_label.as_deref(), Some("70B"));

        // Persist and reload scan cache, verifying corrupt cache quarantine too.
        let cache_path = root.join("model_scan_cache.json");
        scan_cache
            .save_to_path(&cache_path)
            .expect("save scan cache");
        let reloaded = ModelScanCacheStore::load_from_path(&cache_path).expect("reload scan cache");
        assert_eq!(reloaded.entries.len(), 3);

        // Second scan reuses cached entries cleanly
        let mut reloaded_cache = reloaded;
        let second = scan_model_folders(
            std::slice::from_ref(&root),
            &hw,
            &bench_cache,
            &mut reloaded_cache,
            &ModelScanOptions::default(),
            &cancel,
        );
        assert_eq!(second.models.len(), 3);

        // Corrupt cache file gets quarantined instead of failing
        fs::write(&cache_path, b"{ corrupt json").expect("corrupt cache");
        let (clean, warn) = ModelScanCacheStore::load_or_quarantine(&cache_path);
        assert!(clean.entries.is_empty());
        assert!(warn.is_some());

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn scanner_respects_cancellation_flag() {
        let root =
            std::env::temp_dir().join(format!("speedia_models_cancel_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("create root");
        fs::write(
            root.join("model.gguf"),
            sample_gguf_bytes("Cancel Me", "3B", None),
        )
        .expect("write model");

        let hw = test_hardware(Some(3200), Some(2));
        let bench_cache = BenchCacheStore::new();
        let mut scan_cache = ModelScanCacheStore::new();
        let cancel = AtomicBool::new(true);

        let result = scan_model_folders(
            std::slice::from_ref(&root),
            &hw,
            &bench_cache,
            &mut scan_cache,
            &ModelScanOptions::default(),
            &cancel,
        );
        assert!(result.cancelled);
        assert!(result.models.is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn e6_01_newer_schema_scan_cache_stays_untouched_legacy_backed_up_and_corrupt_quarantined() {
        let dir =
            std::env::temp_dir().join(format!("speedia_e6_01_scan_cache_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create dir");

        // 1. Newer schema (v99) stays byte-for-byte intact on load and save attempt.
        let v99_path = dir.join("model_scan_cache_v99.json");
        let v99_bytes = br#"{"schema":"speedia.model_scan_cache.v99","future_field":[1,2,3]}"#;
        fs::write(&v99_path, v99_bytes).expect("write v99 scan cache");
        let (store, warn) = ModelScanCacheStore::load_or_quarantine(&v99_path);
        assert!(store.entries.is_empty());
        let warn_msg = warn.expect("expected newer-schema warning");
        assert!(
            warn_msg.contains("newer version") && warn_msg.contains("speedia.model_scan_cache.v99"),
            "unexpected warning: {warn_msg}"
        );
        assert_eq!(fs::read(&v99_path).expect("read v99"), v99_bytes);
        assert!(matches!(
            store.save_to_path(&v99_path),
            Err(CoreError::NewerSchema { .. })
        ));
        assert_eq!(
            fs::read(&v99_path).expect("read v99 after save attempt"),
            v99_bytes
        );

        // 2. Older schema (v0) preserved as *.v0.bak.
        let v0_path = dir.join("model_scan_cache_v0.json");
        let v0_bytes = br#"{"schema":"speedia.model_scan_cache.v0","entries":[{}]}"#;
        fs::write(&v0_path, v0_bytes).expect("write v0 scan cache");
        let (v0_store, v0_warn) = ModelScanCacheStore::load_or_quarantine(&v0_path);
        assert!(v0_store.entries.is_empty());
        assert!(v0_warn.is_some());
        let v0_bak = dir.join("model_scan_cache_v0.json.v0.bak");
        assert!(v0_bak.is_file());
        assert_eq!(fs::read(&v0_bak).expect("read v0 bak"), v0_bytes);

        // 3. Invalid JSON quarantined to *.corrupt.*.bak.
        let bad_path = dir.join("model_scan_cache_bad.json");
        fs::write(&bad_path, "{broken json").expect("write bad scan cache");
        let (_, bad_warn) = ModelScanCacheStore::load_or_quarantine(&bad_path);
        assert!(bad_warn.is_some());
        assert!(!bad_path.exists());
        let files: Vec<String> = fs::read_dir(&dir)
            .expect("read dir")
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            files
                .iter()
                .any(|n| n.starts_with("model_scan_cache_bad.json.corrupt.") && n.ends_with(".bak")),
            "expected corrupt quarantine backup: {files:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn validate_local_scan_path_rejects_leading_whitespace_and_mixed_unc_slashes() {
        for bad in [
            r" \/host\share\models",
            r"/\host/share/models",
            r"\/host\share\models",
            r" C:\models",
            r"C:\models ",
        ] {
            assert!(
                validate_local_scan_path(Path::new(bad)).is_err(),
                "expected rejection for '{bad}'"
            );
        }
    }
}
