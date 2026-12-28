//! Pure autotuner core: `llama-bench` argument building & JSON parsing,
//! coordinate-descent optimization (Section 6.5), result caching, checkpointing
//! for cancel/resume, automatic 3-profile generation, and estimated alternatives.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::catalog::ParamCatalog;
use crate::engine_config::{
    EngineConfig, FlashAttnFlagStyle, FlashAttnMode, SupportedFlags, parse_llama_help,
};
use crate::gguf::ModelInfo;
use crate::hardware::{HardwareFingerprint, PowerState};
use crate::heuristics::suggest_config;
use crate::planner::{
    KvCacheType, MemoryPlan, PlanRequest, plan_memory, plan_memory_with_overrides,
};
use crate::profile::{
    BENCH_RESULT_SCHEMA_V1, BUILTIN_PROFILE_FAST_ID, BUILTIN_PROFILE_LIGHTWEIGHT_ID,
    BUILTIN_PROFILE_LONG_CONTEXT_ID, BenchResult, PROFILE_SCHEMA_V1, Profile, ResolvedProfile,
};
use crate::restore::{ProcessPriority, now_unix_ms};
use crate::{
    CoreError, OptimizationGoal, StateFileSchemaStatus, backup_legacy_schema_file,
    ensure_writable_schema, format_newer_schema_notice, inspect_state_file_schema,
    quarantine_corrupt_file, read_bounded_utf8_file, validate_schema, write_atomic_unique,
};

/// Maximum size permitted when loading `bench_cache.json` (8 MiB).
pub const MAX_BENCH_CACHE_BYTES: u64 = 8 * 1024 * 1024;

/// Maximum number of entries retained in `bench_cache.json` (LRU eviction).
pub const MAX_BENCH_CACHE_ENTRIES: usize = 100;

/// Maximum size permitted when loading `tuner_checkpoint.json` (2 MiB).
pub const MAX_TUNER_CHECKPOINT_BYTES: u64 = 2 * 1024 * 1024;

/// Legacy v1 schema identifier for persisted [`BenchCacheStore`] (`bench_cache.json`).
pub const BENCH_CACHE_SCHEMA_V1: &str = "speedia.bench_cache.v1";

/// Versioned schema identifier for persisted [`BenchCacheStore`] (`bench_cache.json`, D10 defaults baseline).
pub const BENCH_CACHE_SCHEMA_V2: &str = "speedia.bench_cache.v2";

/// Legacy v1 schema identifier for persisted [`TunerCheckpoint`] (`tuner_checkpoint.json`).
pub const TUNER_CHECKPOINT_SCHEMA_V1: &str = "speedia.tuner_checkpoint.v1";

/// Versioned schema identifier for persisted [`TunerCheckpoint`] (`tuner_checkpoint.json`, D10 defaults baseline).
pub const TUNER_CHECKPOINT_SCHEMA_V2: &str = "speedia.tuner_checkpoint.v2";

/// Legacy v1 schema identifier for [`TunerReport`].
pub const TUNER_REPORT_SCHEMA_V1: &str = "speedia.tuner_report.v1";

/// Versioned schema identifier for [`TunerReport`] (D10 defaults baseline).
pub const TUNER_REPORT_SCHEMA_V2: &str = "speedia.tuner_report.v2";

/// Baseline comparison reference identifier stored in [`BenchCacheKey`] (D10).
pub const BASELINE_REFERENCE_LLAMA_DEFAULTS: &str = "llama_defaults";

/// Default benchmark repetitions after the discarded warmup run.
pub const DEFAULT_REPETITIONS: u32 = 3;

/// Minimum autotuner time budget in seconds.
pub const MIN_TIME_BUDGET_SECS: u64 = 5;

/// Default autotuner time budget in seconds (10 minutes).
pub const DEFAULT_TIME_BUDGET_SECS: u64 = 600;

/// Lower bound for adaptive default time budget (seconds).
pub const ADAPTIVE_BUDGET_MIN_SECS: u64 = DEFAULT_TIME_BUDGET_SECS;

/// Upper bound for adaptive default time budget (seconds, 30 minutes).
pub const ADAPTIVE_BUDGET_MAX_SECS: u64 = 1_800;

/// Stop exploring additional candidates in a step after this many consecutive non-improving trials.
pub const MAX_CONSECUTIVE_NON_IMPROVING: u32 = 2;

/// Maximum autotuner time budget in seconds (1 hour).
pub const MAX_TIME_BUDGET_SECS: u64 = 3_600;

/// Computes the adaptive default time budget from an estimated total run duration:
/// `clamp(ceil(estimated_total_secs * 1.2), 600, 1800)`.
pub fn compute_adaptive_budget_secs(estimated_total_secs: u64) -> u64 {
    let padded = ((estimated_total_secs as f64) * 1.2).ceil() as u64;
    padded.clamp(ADAPTIVE_BUDGET_MIN_SECS, ADAPTIVE_BUDGET_MAX_SECS)
}

/// Improvements strictly below 3% are treated as measurement noise (Section 6.5).
pub const NOISE_THRESHOLD_RATIO: f64 = 0.03;

/// Maximum wall-clock time allowed for any single candidate `llama-bench` trial (seconds).
pub const DEFAULT_TRIAL_TIMEOUT_SECS: u64 = 120;

/// Runtime capabilities detected from `llama-bench --help`, `--version`, and `--list-devices`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BenchCapabilities {
    pub version: Option<String>,
    pub supported_flags: SupportedFlags,
    pub has_no_warmup: bool,
    pub has_offline: bool,
    pub has_load_mode: bool,
    pub has_mmap_flag: bool,
    pub flash_attn_numeric: bool,
    #[serde(default)]
    pub no_op_offload_numeric: bool,
    pub backends: Vec<String>,
}

impl BenchCapabilities {
    /// Parses `llama-bench --help` output alongside optional `--version` and backend names.
    pub fn from_help(help_text: &str, version: Option<String>, backends: Vec<String>) -> Self {
        let supported_flags = parse_llama_help(help_text);
        let flash_attn_numeric = help_text.lines().any(|line| {
            let trimmed = line.trim_start();
            trimmed.starts_with('-')
                && (trimmed.contains("-fa") || trimmed.contains("--flash-attn"))
                && trimmed.contains("0|1")
        });
        let no_op_aliases: Vec<&str> = ParamCatalog::default_catalog()
            .get("no_op_offload")
            .map(|spec| spec.aliases.iter().map(String::as_str).collect())
            .unwrap_or_default();
        let no_op_offload_numeric = help_text.lines().any(|line| {
            let trimmed = line.trim_start();
            trimmed.starts_with('-')
                && no_op_aliases.iter().any(|alias| trimmed.contains(alias))
                && trimmed.contains("0|1")
        });

        Self {
            version,
            has_no_warmup: supported_flags.supports("--no-warmup"),
            has_offline: supported_flags.supports("--offline"),
            has_load_mode: supported_flags.supports("--load-mode")
                || supported_flags.supports("-lm"),
            has_mmap_flag: supported_flags.supports("--mmap")
                || supported_flags.supports("--no-mmap"),
            flash_attn_numeric,
            no_op_offload_numeric,
            supported_flags,
            backends,
        }
    }

    /// Returns the supported CLI flag for catalog parameter `no_op_offload` if advertised.
    pub fn resolve_no_op_offload_flag(&self) -> Option<String> {
        let spec = ParamCatalog::default_catalog().get("no_op_offload")?;
        if self.supported_flags.supports(&spec.flag) {
            return Some(spec.flag.clone());
        }
        spec.aliases
            .iter()
            .find(|alias| self.supported_flags.supports(alias))
            .cloned()
    }

    /// Returns `true` if `llama-bench` advertises the catalog `no_op_offload` flag.
    pub fn supports_no_op_offload(&self) -> bool {
        self.resolve_no_op_offload_flag().is_some()
    }

    /// Returns `true` if `llama-bench` supports KV cache quantization flags (`-ctk`/`-ctv`).
    pub fn supports_kv_cache_type(&self) -> bool {
        (self.supported_flags.supports("-ctk") || self.supported_flags.supports("--cache-type-k"))
            && (self.supported_flags.supports("-ctv")
                || self.supported_flags.supports("--cache-type-v"))
    }

    /// Returns `true` if `llama-bench` supports Flash Attention (`-fa` / `--flash-attn`).
    pub fn supports_flash_attn(&self) -> bool {
        self.supported_flags.supports("-fa") || self.supported_flags.supports("--flash-attn")
    }
}

/// Parameters for a single `llama-bench` invocation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BenchRunParams {
    pub model_path: String,
    pub threads: Option<u32>,
    pub gpu_layers: Option<u32>,
    pub batch_size: Option<u32>,
    pub ubatch_size: Option<u32>,
    pub flash_attn: Option<FlashAttnMode>,
    pub cache_type_k: Option<KvCacheType>,
    pub cache_type_v: Option<KvCacheType>,
    pub no_mmap: bool,
    pub mlock: bool,
    #[serde(default)]
    pub no_op_offload: bool,
    #[serde(default)]
    pub cpu_moe: bool,
    pub n_cpu_moe: Option<u32>,
    #[serde(default)]
    pub fallback_cpu_moe_layers: Option<u32>,
    pub override_tensors: Vec<String>,
    pub n_prompt: u32,
    pub n_gen: u32,
    pub repetitions: u32,
    pub n_depth: u32,
}

impl BenchRunParams {
    /// Builds [`BenchRunParams`] from an [`EngineConfig`] and workload parameters.
    pub fn from_config(config: &EngineConfig, workload: &BenchWorkload) -> Self {
        Self::from_config_with_layers(config, workload, None)
    }

    /// Builds [`BenchRunParams`] from an [`EngineConfig`], workload, and optional model layer count
    /// (used to fall back to `-ncmoe <n_layer>` when `llama-bench` lacks `--cpu-moe`).
    pub fn from_config_with_layers(
        config: &EngineConfig,
        workload: &BenchWorkload,
        model_n_layers: Option<u32>,
    ) -> Self {
        Self {
            model_path: config.model_path.clone(),
            threads: config.threads,
            gpu_layers: config.gpu_layers,
            batch_size: config.batch_size,
            ubatch_size: config.ubatch_size,
            flash_attn: config.flash_attn,
            cache_type_k: config.cache_type_k,
            cache_type_v: config.cache_type_v,
            no_mmap: config.no_mmap,
            mlock: config.mlock,
            no_op_offload: config.no_op_offload,
            cpu_moe: config.cpu_moe,
            n_cpu_moe: config.n_cpu_moe,
            fallback_cpu_moe_layers: model_n_layers,
            override_tensors: config.override_tensors.clone(),
            n_prompt: workload.n_prompt.max(1),
            n_gen: workload.n_gen.max(1),
            repetitions: workload.repetitions.max(1),
            n_depth: 0,
        }
    }
}

/// Builds the argument vector (excluding binary path) for `llama-bench`.
pub fn build_llama_bench_args(
    params: &BenchRunParams,
    caps: Option<&BenchCapabilities>,
    skip_builtin_warmup: bool,
) -> Vec<String> {
    let mut args = vec![
        "-m".to_owned(),
        params.model_path.clone(),
        "-o".to_owned(),
        "json".to_owned(),
        "-r".to_owned(),
        params.repetitions.max(1).to_string(),
        "-p".to_owned(),
        params.n_prompt.max(1).to_string(),
        "-n".to_owned(),
        params.n_gen.max(1).to_string(),
    ];

    if params.n_depth > 0 {
        args.push("-d".to_owned());
        args.push(params.n_depth.to_string());
    }

    if skip_builtin_warmup && caps.is_some_and(|c| c.has_no_warmup) {
        args.push("--no-warmup".to_owned());
    }
    if caps.is_some_and(|c| c.has_offline) {
        args.push("--offline".to_owned());
    }

    let supports = |short: &str, long: &str| -> Option<String> {
        match caps {
            None => Some(short.to_owned()),
            Some(c) => {
                if c.supported_flags.supports(short) {
                    Some(short.to_owned())
                } else if c.supported_flags.supports(long) {
                    Some(long.to_owned())
                } else {
                    None
                }
            }
        }
    };

    if let Some(t) = params.threads
        && let Some(flag) = supports("-t", "--threads")
    {
        args.push(flag);
        args.push(t.to_string());
    }

    if let Some(ngl) = params.gpu_layers
        && let Some(flag) = supports("-ngl", "--n-gpu-layers")
    {
        args.push(flag);
        args.push(ngl.to_string());
    }

    if let Some(b) = params.batch_size
        && let Some(flag) = supports("-b", "--batch-size")
    {
        args.push(flag);
        args.push(b.to_string());
    }

    if let Some(ub) = params.ubatch_size
        && let Some(flag) = supports("-ub", "--ubatch-size")
    {
        args.push(flag);
        args.push(ub.to_string());
    }

    if let Some(fa) = params.flash_attn
        && let Some(flag) = supports("-fa", "--flash-attn")
    {
        let numeric = caps.is_some_and(|c| c.flash_attn_numeric);
        if numeric {
            match fa {
                FlashAttnMode::On => {
                    args.push(flag);
                    args.push("1".to_owned());
                }
                FlashAttnMode::Off => {
                    args.push(flag);
                    args.push("0".to_owned());
                }
                FlashAttnMode::Auto => {}
            }
        } else if caps
            .is_some_and(|c| c.supported_flags.flash_attn_style == FlashAttnFlagStyle::BooleanFlag)
        {
            if fa == FlashAttnMode::On {
                args.push(flag);
            }
        } else {
            args.push(flag);
            args.push(fa.llama_flag_value().to_owned());
        }
    }

    if let Some(ctk) = params.cache_type_k
        && let Some(flag) = supports("-ctk", "--cache-type-k")
    {
        args.push(flag);
        args.push(ctk.llama_flag_value().to_owned());
    }
    if let Some(ctv) = params.cache_type_v
        && let Some(flag) = supports("-ctv", "--cache-type-v")
    {
        args.push(flag);
        args.push(ctv.llama_flag_value().to_owned());
    }

    if params.no_mmap || params.mlock {
        if let Some(lm_flag) = supports("-lm", "--load-mode") {
            let mode = match (params.no_mmap, params.mlock) {
                (true, true) => "mlock",
                (true, false) => "none",
                (false, true) => "mmap+mlock",
                (false, false) => "auto",
            };
            args.push(lm_flag);
            args.push(mode.to_owned());
        } else if params.no_mmap && caps.is_some_and(|c| c.supported_flags.supports("--mmap")) {
            args.push("--mmap".to_owned());
            args.push("0".to_owned());
        } else if params.no_mmap && caps.is_some_and(|c| c.supported_flags.supports("--no-mmap")) {
            args.push("--no-mmap".to_owned());
        }
    }

    if params.no_op_offload
        && let Some(spec) = ParamCatalog::default_catalog().get("no_op_offload")
    {
        match caps {
            Some(c) => {
                if let Some(flag) = c.resolve_no_op_offload_flag() {
                    args.push(flag);
                    if c.no_op_offload_numeric {
                        args.push("1".to_owned());
                    }
                }
            }
            None => {
                args.push(spec.flag.clone());
                args.push("1".to_owned());
            }
        }
    }

    if let Some(ncmoe) = params.n_cpu_moe {
        if let Some(flag) = supports("-ncmoe", "--n-cpu-moe") {
            args.push(flag);
            args.push(ncmoe.to_string());
        }
    } else if params.cpu_moe {
        let has_cpu_moe = match caps {
            None => Some("--cpu-moe".to_owned()),
            Some(c) => {
                if c.supported_flags.supports("--cpu-moe") {
                    Some("--cpu-moe".to_owned())
                } else if c.supported_flags.supports("-cmoe") {
                    Some("-cmoe".to_owned())
                } else {
                    None
                }
            }
        };
        if let Some(flag) = has_cpu_moe {
            args.push(flag);
        } else if let Some(flag) = supports("-ncmoe", "--n-cpu-moe") {
            let layers = params
                .fallback_cpu_moe_layers
                .filter(|&n| n > 0)
                .unwrap_or(999);
            args.push(flag);
            args.push(layers.to_string());
        }
    }

    for rule in &params.override_tensors {
        let trimmed = rule.trim();
        if !trimmed.is_empty()
            && let Some(flag) = supports("-ot", "--override-tensor")
        {
            args.push(flag);
            args.push(trimmed.to_owned());
        }
    }

    args
}

/// Computes the exact median of finite samples using `f64::total_cmp`.
pub fn compute_median(samples: &[f64]) -> Option<f64> {
    let mut clean: Vec<f64> = samples.iter().copied().filter(|v| v.is_finite()).collect();
    if clean.is_empty() {
        return None;
    }
    clean.sort_by(f64::total_cmp);
    let mid = clean.len() / 2;
    if clean.len() % 2 == 1 {
        Some(clean[mid])
    } else {
        let a = clean[mid - 1];
        let b = clean[mid];
        Some(a / 2.0 + b / 2.0)
    }
}

/// Parsed single benchmark measurement combining prompt processing (pp) and generation (tg).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchMeasurement {
    pub pp_tokens_per_sec: f64,
    pub tg_tokens_per_sec: f64,
    pub pp_samples: Vec<f64>,
    pub tg_samples: Vec<f64>,
    pub repetitions: u32,
    pub n_prompt: u32,
    pub n_gen: u32,
    pub warmup_discarded: bool,
    pub elapsed_ms: u64,
    pub throttling_detected: bool,
    pub build_number: Option<u64>,
    pub build_commit: Option<String>,
    pub backends: Option<String>,
}

/// Categorized failure from a `llama-bench` invocation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BenchFailureKind {
    OutOfMemory { detail: String },
    Cancelled,
    Timeout,
    ProcessError { detail: String },
    InvalidOutput { detail: String },
}

impl std::fmt::Display for BenchFailureKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OutOfMemory { detail } => write!(f, "out of memory: {detail}"),
            Self::Cancelled => f.write_str("benchmark cancelled"),
            Self::Timeout => f.write_str("benchmark timed out"),
            Self::ProcessError { detail } => write!(f, "llama-bench error: {detail}"),
            Self::InvalidOutput { detail } => write!(f, "invalid llama-bench output: {detail}"),
        }
    }
}

/// Detects out-of-memory errors across CPU, Vulkan, CUDA, ROCm, SYCL, and Metal outputs.
pub fn is_oom_output(stderr: &str, stdout: &str) -> bool {
    let combined = format!("{stderr}\n{stdout}").to_ascii_lowercase();
    const PATTERNS: &[&str] = &[
        "out of memory",
        "outofdevicememory",
        "vk_error_out_of_device_memory",
        "vk_error_out_of_host_memory",
        "cudaerrormemoryallocation",
        "cuda error: out of memory",
        "hipoutofmemory",
        "failed to allocate",
        "memory allocation failed",
        "std::bad_alloc",
        "bad_alloc",
        "insufficient memory",
        "cannot allocate",
        "not enough memory",
    ];
    PATTERNS.iter().any(|p| combined.contains(p))
}

#[derive(Debug, Deserialize)]
struct RawBenchRow {
    #[serde(default)]
    build_commit: Option<String>,
    #[serde(default)]
    build_number: Option<u64>,
    #[serde(default)]
    backends: Option<String>,
    #[serde(default)]
    n_prompt: u32,
    #[serde(default)]
    n_gen: u32,
    #[serde(default)]
    avg_ts: f64,
    #[serde(default)]
    samples_ts: Vec<f64>,
}

/// Parses `llama-bench -o json` (or JSONL) stdout into a [`BenchMeasurement`] using medians.
pub fn parse_llama_bench_json(stdout: &str) -> Result<BenchMeasurement, BenchFailureKind> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return Err(BenchFailureKind::InvalidOutput {
            detail: "llama-bench produced empty stdout".to_owned(),
        });
    }

    let rows = extract_bench_rows(trimmed)?;

    let pp_row = rows
        .iter()
        .find(|r| r.n_prompt > 0 && r.n_gen == 0)
        .ok_or_else(|| BenchFailureKind::InvalidOutput {
            detail: "missing prompt-processing (pp) row in llama-bench output".to_owned(),
        })?;

    let tg_row = rows
        .iter()
        .find(|r| r.n_gen > 0 && r.n_prompt == 0)
        .ok_or_else(|| BenchFailureKind::InvalidOutput {
            detail: "missing token-generation (tg) row in llama-bench output".to_owned(),
        })?;

    let pp_samples: Vec<f64> = pp_row
        .samples_ts
        .iter()
        .copied()
        .filter(|v| v.is_finite() && *v > 0.0)
        .collect();
    let tg_samples: Vec<f64> = tg_row
        .samples_ts
        .iter()
        .copied()
        .filter(|v| v.is_finite() && *v > 0.0)
        .collect();

    let pp_tokens_per_sec = compute_median(&pp_samples)
        .filter(|v| v.is_finite() && *v > 0.0)
        .or_else(|| (pp_row.avg_ts.is_finite() && pp_row.avg_ts > 0.0).then_some(pp_row.avg_ts))
        .ok_or_else(|| BenchFailureKind::InvalidOutput {
            detail: "pp measurement had no positive finite tok/s value".to_owned(),
        })?;

    let tg_tokens_per_sec = compute_median(&tg_samples)
        .filter(|v| v.is_finite() && *v > 0.0)
        .or_else(|| (tg_row.avg_ts.is_finite() && tg_row.avg_ts > 0.0).then_some(tg_row.avg_ts))
        .ok_or_else(|| BenchFailureKind::InvalidOutput {
            detail: "tg measurement had no positive finite tok/s value".to_owned(),
        })?;

    let throttling_detected = tg_samples.len() >= 2
        && tg_samples
            .last()
            .zip(tg_samples.first())
            .is_some_and(|(last, first)| *first > 0.0 && *last < *first * 0.90);

    let repetitions = u32::try_from(tg_samples.len().max(pp_samples.len()))
        .unwrap_or(1)
        .max(1);

    Ok(BenchMeasurement {
        pp_tokens_per_sec,
        tg_tokens_per_sec,
        pp_samples,
        tg_samples,
        repetitions,
        n_prompt: pp_row.n_prompt,
        n_gen: tg_row.n_gen,
        warmup_discarded: true,
        elapsed_ms: 0,
        throttling_detected,
        build_number: tg_row.build_number.or(pp_row.build_number),
        build_commit: tg_row
            .build_commit
            .clone()
            .or_else(|| pp_row.build_commit.clone()),
        backends: tg_row.backends.clone().or_else(|| pp_row.backends.clone()),
    })
}

fn extract_bench_rows(trimmed: &str) -> Result<Vec<RawBenchRow>, BenchFailureKind> {
    // 1. Scan every `[` candidate for a complete JSON array of RawBenchRow using streaming
    //    deserialization so bracketed log lines before/after the array or `samples_ts: [...]`
    //    inside JSONL lines never corrupt parsing.
    for (idx, _) in trimmed.match_indices('[') {
        let mut stream =
            serde_json::Deserializer::from_str(&trimmed[idx..]).into_iter::<Vec<RawBenchRow>>();
        if let Some(Ok(rows)) = stream.next()
            && !rows.is_empty()
            && rows.iter().any(|r| r.n_prompt > 0 || r.n_gen > 0)
        {
            return Ok(rows);
        }
    }

    // 2. Fall back to JSONL (one or more JSON objects per line).
    let mut parsed_lines = Vec::new();
    for line in trimmed.lines() {
        let l = line.trim();
        if !l.starts_with('{') {
            continue;
        }
        let stream = serde_json::Deserializer::from_str(l).into_iter::<RawBenchRow>();
        for item in stream {
            match item {
                Ok(row) if row.n_prompt > 0 || row.n_gen > 0 => parsed_lines.push(row),
                Ok(_) => {}
                Err(_) => break,
            }
        }
    }
    if parsed_lines.is_empty() {
        return Err(BenchFailureKind::InvalidOutput {
            detail: "no valid JSON or JSONL rows found in llama-bench stdout".to_owned(),
        });
    }
    Ok(parsed_lines)
}

/// Workload sizing for `llama-bench` runs (longer runs on battery/laptops to expose throttling).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BenchWorkload {
    pub n_prompt: u32,
    pub n_gen: u32,
    pub repetitions: u32,
    pub extended_for_throttling: bool,
}

impl BenchWorkload {
    /// Derives prompt/gen token counts and repetitions from hardware power/form-factor and options.
    pub fn for_hardware(hardware: &HardwareFingerprint, options: &TunerOptions) -> Self {
        let on_battery = matches!(
            hardware.power.as_option().copied(),
            Some(PowerState::Battery)
        );
        let mobile_cpu = hardware
            .cpu
            .model
            .as_option()
            .is_some_and(|name| is_likely_mobile_cpu(name));
        let has_dedicated_gpu = hardware.best_dedicated_gpu().is_some();

        let (default_p, default_n, extended) = if on_battery || options.extended_thermal_test {
            (1024, 256, true)
        } else if mobile_cpu && !has_dedicated_gpu {
            (768, 192, true)
        } else {
            (512, 128, false)
        };

        Self {
            n_prompt: options.n_prompt_override.unwrap_or(default_p).max(16),
            n_gen: options.n_gen_override.unwrap_or(default_n).max(8),
            repetitions: options
                .repetitions_override
                .unwrap_or(DEFAULT_REPETITIONS)
                .max(1),
            extended_for_throttling: extended,
        }
    }
}

fn is_likely_mobile_cpu(model: &str) -> bool {
    let upper = model.to_ascii_uppercase();
    if upper.contains("MOBILE") || upper.contains("LAPTOP") {
        return true;
    }
    upper
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| {
            if tok.len() >= 4 && tok.chars().any(|c| c.is_ascii_digit()) {
                tok.ends_with('U')
                    || tok.ends_with('P')
                    || tok.ends_with('H')
                    || tok.ends_with("HS")
                    || tok.ends_with("HX")
            } else {
                false
            }
        })
}

/// Generates up to 3 focused thread candidates around the heuristic:
/// half physical cores, the heuristic thread count (`phys` on AC or `2/3 * phys` on battery),
/// and logical cores.
pub fn thread_candidates(hardware: &HardwareFingerprint) -> Vec<u32> {
    let phys = hardware
        .cpu
        .physical_cores
        .as_option()
        .copied()
        .map(|n| n as u32)
        .filter(|&n| n > 0)
        .unwrap_or(4);
    let logical = hardware
        .cpu
        .logical_cores
        .as_option()
        .copied()
        .map(|n| n as u32)
        .filter(|&n| n >= phys)
        .unwrap_or(phys);
    let on_battery = matches!(
        hardware.power.as_option().copied(),
        Some(PowerState::Battery)
    );
    let heuristic = if on_battery {
        ((phys * 2) / 3).max(1)
    } else {
        phys
    };

    let mut selected = BTreeSet::new();
    selected.insert((phys / 2).max(1));
    selected.insert(heuristic);
    selected.insert(logical.max(1));
    selected.into_iter().take(3).collect()
}

/// Generates GPU layer candidates (`max_fitting`, `max_fitting / 2`, `0`) when a GPU backend exists.
///
/// Orders full offload (`max_fitting`) first; Step 2 evaluates all three regimes (full offload,
/// hybrid, and CPU-only `-ngl 0`) without early-stop pruning so neither full GPU offload nor
/// CPU-only is silently skipped.
pub fn gpu_layers_candidates(
    hardware: &HardwareFingerprint,
    model: &ModelInfo,
    plan: &MemoryPlan,
    bench_backends: &[String],
) -> Vec<u32> {
    let has_gpu_backend = !bench_backends.is_empty()
        && bench_backends
            .iter()
            .any(|b| !b.eq_ignore_ascii_case("cpu"));
    let hw_has_gpu_backend = hardware.gpus.iter().any(|g| {
        g.backend
            .as_option()
            .is_some_and(|b| !b.eq_ignore_ascii_case("cpu"))
    });

    if !has_gpu_backend && !hw_has_gpu_backend {
        return Vec::new();
    }

    let max_fitting = match plan.recommendations.suggested_gpu_layers {
        Some(n) if n > 0 => n,
        Some(_) => 0,
        None => {
            if hardware.best_integrated_gpu().is_some() && plan.fits {
                model.metadata.n_layer.max(1)
            } else {
                0
            }
        }
    };

    if max_fitting == 0 {
        return Vec::new();
    }

    let mut out = Vec::with_capacity(3);
    for candidate in [max_fitting, (max_fitting / 2).max(1), 0] {
        if !out.contains(&candidate) {
            out.push(candidate);
        }
    }
    out
}

/// Generates batch/ubatch candidates (`1024, 512, 256, 128, 2048`) capped by `limit`.
///
/// Orders `1024` and `512` ahead of smaller batches and `2048` (which matches the llama.cpp and
/// heuristic default) so early-stopping after two consecutive non-improving trials explores the
/// most plausible alternatives first and never prunes `-b 512`.
pub fn batch_candidates(limit: u32) -> Vec<u32> {
    let base = [1024_u32, 512, 256, 128, 2048];
    let filtered: Vec<u32> = base.into_iter().filter(|&v| v <= limit).collect();
    if filtered.is_empty() {
        vec![limit.clamp(1, 512)]
    } else {
        filtered
    }
}

/// Computes a stable SHA-256 fingerprint over non-volatile host hardware fields.
///
/// Volatile metrics such as `available_bytes` and `vram_free_bytes` are intentionally excluded
/// so cache entries remain valid across normal desktop memory fluctuations.
pub fn compute_hardware_hash(hardware: &HardwareFingerprint) -> String {
    let mut hasher = Sha256::new();
    hasher.update(
        hardware
            .cpu
            .model
            .as_option()
            .map_or("unknown", String::as_str)
            .as_bytes(),
    );
    hasher.update(b"|");
    hasher.update(hardware.cpu.arch.as_bytes());
    hasher.update(b"|");
    hasher.update(
        hardware
            .cpu
            .physical_cores
            .as_option()
            .copied()
            .unwrap_or(0)
            .to_string()
            .as_bytes(),
    );
    hasher.update(b"|");
    hasher.update(
        hardware
            .cpu
            .logical_cores
            .as_option()
            .copied()
            .unwrap_or(0)
            .to_string()
            .as_bytes(),
    );
    let mut simd = hardware.cpu.instruction_sets.clone();
    simd.sort();
    for inst in simd {
        hasher.update(b",");
        hasher.update(inst.as_bytes());
    }
    hasher.update(b"|ram=");
    hasher.update(
        hardware
            .ram
            .total_bytes
            .as_option()
            .copied()
            .unwrap_or(0)
            .to_string()
            .as_bytes(),
    );
    hasher.update(b",");
    hasher.update(
        hardware
            .ram
            .speed_mts
            .as_option()
            .copied()
            .unwrap_or(0)
            .to_string()
            .as_bytes(),
    );
    hasher.update(b",");
    hasher.update(
        hardware
            .ram
            .channels
            .as_option()
            .copied()
            .unwrap_or(0)
            .to_string()
            .as_bytes(),
    );

    let mut gpu_strs: Vec<String> = hardware
        .gpus
        .iter()
        .map(|g| {
            format!(
                "{}:{:?}:{}:{}",
                g.name,
                g.kind,
                g.vram_total_bytes.as_option().copied().unwrap_or(0),
                g.backend.as_option().map_or("unknown", String::as_str)
            )
        })
        .collect();
    gpu_strs.sort();
    for gs in gpu_strs {
        hasher.update(b"|gpu=");
        hasher.update(gs.as_bytes());
    }
    hasher.update(b"|os=");
    hasher.update(hardware.os.family.as_bytes());

    let digest = hasher.finalize();
    hex_encode(&digest)
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn normalize_backends(backends: &[String]) -> Vec<String> {
    let mut out: Vec<String> = backends
        .iter()
        .map(|b| b.trim().to_ascii_lowercase())
        .filter(|b| !b.is_empty())
        .collect();
    out.sort();
    out.dedup();
    out
}

fn format_workload_signature(workload: &BenchWorkload) -> String {
    format!(
        "p={}:n={}:r={}:ext={}",
        workload.n_prompt,
        workload.n_gen,
        workload.repetitions,
        u8::from(workload.extended_for_throttling)
    )
}

fn hash_length_prefixed(hasher: &mut Sha256, tag: &[u8], value: &[u8]) {
    hasher.update(tag);
    hasher.update((value.len() as u64).to_le_bytes());
    hasher.update(value);
}

/// Cache key specified in Section 6.5 and D10:
/// model fast hash + quantization + engine version + engine backends + hardware hash + power state
/// (+ KV policy, goal, workload signature, and baseline reference).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BenchCacheKey {
    pub model_fast_hash: String,
    pub quantization: String,
    pub engine_version: String,
    #[serde(default)]
    pub engine_backends: Vec<String>,
    pub hardware_hash: String,
    pub power_state: String,
    #[serde(default)]
    pub allow_kv_quality_loss: bool,
    #[serde(default)]
    pub goal: Option<OptimizationGoal>,
    #[serde(default)]
    pub workload_signature: String,
    #[serde(default)]
    pub baseline_reference: String,
}

impl BenchCacheKey {
    /// Builds a [`BenchCacheKey`] from current model, engine, hardware, and KV policy.
    pub fn build(
        model: &ModelInfo,
        engine_version: Option<&str>,
        hardware: &HardwareFingerprint,
        allow_kv_quality_loss: bool,
    ) -> Self {
        Self::build_full(
            model,
            engine_version,
            &[],
            hardware,
            allow_kv_quality_loss,
            None,
            None,
        )
    }

    /// Builds a full [`BenchCacheKey`] including engine backends, goal, and workload signature.
    pub fn build_full(
        model: &ModelInfo,
        engine_version: Option<&str>,
        engine_backends: &[String],
        hardware: &HardwareFingerprint,
        allow_kv_quality_loss: bool,
        goal: Option<OptimizationGoal>,
        workload: Option<&BenchWorkload>,
    ) -> Self {
        let power_state = match hardware.power.as_option().copied() {
            Some(PowerState::Ac) => "ac",
            Some(PowerState::Battery) => "battery",
            None => "unknown",
        };
        Self {
            model_fast_hash: model.fast_hash.clone(),
            quantization: model.metadata.quantization.display_name(),
            engine_version: engine_version
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .unwrap_or("unknown")
                .to_owned(),
            engine_backends: normalize_backends(engine_backends),
            hardware_hash: compute_hardware_hash(hardware),
            power_state: power_state.to_owned(),
            allow_kv_quality_loss,
            goal,
            workload_signature: workload.map(format_workload_signature).unwrap_or_default(),
            baseline_reference: BASELINE_REFERENCE_LLAMA_DEFAULTS.to_owned(),
        }
    }

    /// Returns `true` when the environment, backends, model, baseline reference, and KV policy match
    /// (allowing profile hydration across goals/workloads while preventing backend or KV-policy bleed).
    pub fn matches_environment(&self, other: &Self) -> bool {
        self.matches_environment_ignoring_power_state(other)
            && self.power_state == other.power_state
    }

    /// Returns `true` when the model, quantization, engine version/backends, hardware hash,
    /// baseline reference, and KV policy match, ignoring `power_state` (used for display-only
    /// lookup in Decision D19, never for profile hydration).
    pub fn matches_environment_ignoring_power_state(&self, other: &Self) -> bool {
        self.model_fast_hash == other.model_fast_hash
            && self.quantization == other.quantization
            && self.engine_version == other.engine_version
            && self.engine_backends == other.engine_backends
            && self.hardware_hash == other.hardware_hash
            && self.allow_kv_quality_loss == other.allow_kv_quality_loss
            && self.baseline_reference == other.baseline_reference
    }

    /// Deterministic length-prefixed SHA-256 hex digest of all cache key components.
    pub fn digest(&self) -> String {
        let mut hasher = Sha256::new();
        hash_length_prefixed(&mut hasher, b"m:", self.model_fast_hash.as_bytes());
        hash_length_prefixed(&mut hasher, b"q:", self.quantization.as_bytes());
        hash_length_prefixed(&mut hasher, b"v:", self.engine_version.as_bytes());
        hasher.update(b"b:");
        hasher.update((self.engine_backends.len() as u64).to_le_bytes());
        for backend in &self.engine_backends {
            hash_length_prefixed(&mut hasher, b"bi:", backend.as_bytes());
        }
        hash_length_prefixed(&mut hasher, b"h:", self.hardware_hash.as_bytes());
        hash_length_prefixed(&mut hasher, b"p:", self.power_state.as_bytes());
        hash_length_prefixed(
            &mut hasher,
            b"k:",
            if self.allow_kv_quality_loss {
                b"1"
            } else {
                b"0"
            },
        );
        let goal_str = match self.goal {
            Some(OptimizationGoal::Fast) => "fast",
            Some(OptimizationGoal::LongContext) => "long_context",
            Some(OptimizationGoal::Lightweight) => "lightweight",
            None => "",
        };
        hash_length_prefixed(&mut hasher, b"g:", goal_str.as_bytes());
        hash_length_prefixed(&mut hasher, b"w:", self.workload_signature.as_bytes());
        hash_length_prefixed(&mut hasher, b"r:", self.baseline_reference.as_bytes());
        hex_encode(&hasher.finalize())
    }
}

fn default_true() -> bool {
    true
}

/// Persisted autotuner cache entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchCacheEntry {
    pub key: BenchCacheKey,
    pub key_digest: String,
    pub created_at_unix_ms: u64,
    #[serde(default = "default_true")]
    pub complete: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps_done: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps_total: Option<u32>,
    pub report: TunerReport,
}

/// Persistent cache of autotuner benchmark reports (`bench_cache.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchCacheStore {
    pub schema: String,
    #[serde(default)]
    pub entries: Vec<BenchCacheEntry>,
}

impl Default for BenchCacheStore {
    fn default() -> Self {
        Self::new()
    }
}

impl BenchCacheStore {
    /// Creates an empty v2 cache store.
    pub fn new() -> Self {
        Self {
            schema: BENCH_CACHE_SCHEMA_V2.to_owned(),
            entries: Vec::new(),
        }
    }

    /// Validates cache schema version, digests, finite speeds, and embedded configs/profiles.
    pub fn validate(&self) -> Result<(), CoreError> {
        validate_schema(&self.schema, BENCH_CACHE_SCHEMA_V2)?;
        if self.entries.len() > MAX_BENCH_CACHE_ENTRIES * 4 {
            return Err(CoreError::Validation(format!(
                "bench cache contains too many entries ({})",
                self.entries.len()
            )));
        }
        for entry in &self.entries {
            if entry.key_digest != entry.key.digest() {
                return Err(CoreError::Validation(
                    "bench cache entry key_digest does not match key".to_owned(),
                ));
            }
            validate_tuner_report(&entry.report)?;
        }
        Ok(())
    }

    /// Loads `bench_cache.json` from `path` with size bounds, returning an empty store when absent.
    pub fn load_from_path(path: &Path) -> Result<Self, CoreError> {
        if !path.is_file() {
            return Ok(Self::new());
        }
        let raw = read_bounded_utf8_file(path, MAX_BENCH_CACHE_BYTES)?;
        let store: Self = serde_json::from_str(&raw)?;
        store.validate()?;
        Ok(store)
    }

    /// Loads `bench_cache.json`, preserving newer-schema files untouched (D18), backing up
    /// older-schema caches to `.vN.bak` with an upgrade notice, and quarantining corrupt files
    /// to `.corrupt.*.bak` with a warning.
    pub fn load_or_quarantine(path: &Path) -> (Self, Option<String>) {
        match inspect_state_file_schema(
            path,
            MAX_BENCH_CACHE_BYTES,
            "bench_cache",
            2,
            Some("entries"),
        ) {
            StateFileSchemaStatus::Newer { found_schema, .. } => (
                Self::new(),
                Some(format_newer_schema_notice(
                    "bench_cache.json",
                    &found_schema,
                    BENCH_CACHE_SCHEMA_V2,
                )),
            ),
            StateFileSchemaStatus::Older {
                found_schema,
                found_version,
                item_count,
            } => {
                let legacy_count = item_count.unwrap_or(1);
                let backup_note = match backup_legacy_schema_file(path, found_version) {
                    Some(bak) => format!(" Backed up legacy file to '{}'.", bak.display()),
                    None => String::new(),
                };
                (
                    Self::new(),
                    Some(format!(
                        "bench_cache.json uses legacy schema '{found_schema}' without llama.cpp defaults baseline; invalidated {legacy_count} old entry(ies) and started a clean '{BENCH_CACHE_SCHEMA_V2}' cache.{backup_note}"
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
                            "bench_cache.json was unreadable or invalid ({err}); backed up to '{}' and started a clean cache.",
                            bak.display()
                        ),
                        None => format!(
                            "bench_cache.json was unreadable or invalid ({err}); starting a clean cache."
                        ),
                    };
                    (Self::new(), Some(warning))
                }
            },
        }
    }

    /// Atomically persists `bench_cache.json` to `path`, refusing to overwrite newer-schema files (D18).
    pub fn save_to_path(&self, path: &Path) -> Result<(), CoreError> {
        ensure_writable_schema(path, MAX_BENCH_CACHE_BYTES, "bench_cache", 2)?;
        self.validate()?;
        let payload = serde_json::to_string_pretty(self)?;
        write_atomic_unique(path, payload.as_bytes())
    }

    /// Finds an exact match for `key`.
    pub fn find(&self, key: &BenchCacheKey) -> Option<&BenchCacheEntry> {
        let digest = key.digest();
        self.entries
            .iter()
            .find(|e| e.key_digest == digest && &e.key == key)
    }

    /// Finds a matching entry for the same model + quantization + engine + hardware + power state.
    ///
    /// Complete entries always take precedence over partial entries (D11).
    pub fn find_for_environment(&self, key: &BenchCacheKey) -> Option<&BenchCacheEntry> {
        let exact_digest = key.digest();
        self.entries
            .iter()
            .filter(|e| e.key.matches_environment(key))
            .max_by_key(|e| {
                let is_exact = e.key_digest == exact_digest && &e.key == key;
                (e.complete, is_exact, e.created_at_unix_ms)
            })
    }

    /// Finds the most recent **complete** entry matching the same environment under a **different**
    /// power state, returning the entry alongside its recorded `power_state` string (Decision D19).
    ///
    /// Intended solely for display in the Model Explorer; profile hydration for launching MUST
    /// continue using [`Self::find_for_environment`] (exact `power_state` match).
    pub fn find_for_environment_any_power_state(
        &self,
        key: &BenchCacheKey,
    ) -> Option<(&BenchCacheEntry, &str)> {
        self.entries
            .iter()
            .filter(|e| {
                e.complete
                    && e.key.matches_environment_ignoring_power_state(key)
                    && e.key.power_state != key.power_state
            })
            .max_by_key(|e| e.created_at_unix_ms)
            .map(|e| (e, e.key.power_state.as_str()))
    }

    /// Inserts or updates a cache entry for `report`, evicting oldest entries beyond [`MAX_BENCH_CACHE_ENTRIES`].
    ///
    /// D11 rule: a complete result always replaces a partial entry, while a partial result
    /// (`!report.completed || report.budget_exhausted`) **never** overwrites an existing complete entry.
    /// Returns `true` if the cache was updated, or `false` if an existing complete entry was preserved.
    pub fn upsert(&mut self, key: BenchCacheKey, report: TunerReport) -> bool {
        let digest = key.digest();
        let complete = report.completed && !report.budget_exhausted;
        let steps_done = report
            .steps_done
            .or_else(|| u32::try_from(report.trials.len()).ok());
        let steps_total = report.steps_total.or(steps_done);
        let entry = BenchCacheEntry {
            key: key.clone(),
            key_digest: digest.clone(),
            created_at_unix_ms: now_unix_ms(),
            complete,
            steps_done,
            steps_total,
            report,
        };
        if let Some(existing) = self
            .entries
            .iter_mut()
            .find(|e| e.key_digest == digest && e.key == key)
        {
            if existing.complete && !complete {
                return false;
            }
            *existing = entry;
        } else {
            self.entries.push(entry);
        }
        if self.entries.len() > MAX_BENCH_CACHE_ENTRIES {
            self.entries
                .sort_by_key(|a| std::cmp::Reverse((a.complete, a.created_at_unix_ms)));
            self.entries.truncate(MAX_BENCH_CACHE_ENTRIES);
        }
        true
    }

    /// Clears all entries.
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

/// Hydrates resolved built-in profiles in place from a cached [`TunerReport`], setting
/// `config.model_path` to the current `model_path` and preserving the target `host`/`port`.
///
/// Non-built-in profiles are left untouched. Returns the [`OptimizationGoal`]s hydrated from cache.
pub fn hydrate_builtin_profiles_from_report(
    profiles: &mut [ResolvedProfile],
    cached_report: &TunerReport,
    model_path: &str,
    host: &str,
    port: u16,
) -> Vec<OptimizationGoal> {
    let mut hydrated_goals = Vec::new();
    for resolved in profiles {
        if !resolved.profile.builtin {
            continue;
        }
        if let Some(tuned) = cached_report
            .profiles
            .iter()
            .find(|p| p.profile.goal == resolved.profile.goal)
        {
            let mut cfg = tuned.profile.config.clone();
            cfg.host = host.to_owned();
            cfg.port = port;
            cfg.model_path = model_path.to_owned();
            resolved.profile.config = cfg;
            resolved.profile.bench_result = tuned.profile.bench_result.clone().map(|mut br| {
                br.is_estimated |= tuned.estimated_only;
                br
            });
            resolved.profile.updated_at_unix_ms = tuned.profile.updated_at_unix_ms;
            resolved.plan = Some(tuned.plan.clone());
            hydrated_goals.push(resolved.profile.goal);
        }
    }
    hydrated_goals
}

/// Phase/step of the Section 6.5 coordinate-descent autotuner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TunerStep {
    Defaults,
    Baseline,
    Threads,
    GpuLayers,
    BatchSize,
    UbatchSize,
    FlashAttn,
    KvCache,
    GeneratingProfiles,
    Completed,
    Cancelled,
}

/// Verdict of a single candidate trial inside coordinate descent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrialOutcome {
    Baseline,
    Accepted,
    RejectedNoise,
    RejectedSlower,
    OutOfMemory,
    Failed,
}

/// Single evaluated candidate recorded in the final report and checkpoint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchTrial {
    pub step: TunerStep,
    pub candidate_label: String,
    pub config: EngineConfig,
    pub measurement: Option<BenchMeasurement>,
    pub outcome: TrialOutcome,
    pub tg_delta_percent: Option<f64>,
    pub pp_delta_percent: Option<f64>,
    pub note: Option<String>,
}

/// User-facing options controlling an autotuning session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TunerOptions {
    pub goal: OptimizationGoal,
    pub time_budget_secs: u64,
    #[serde(default)]
    pub time_budget_explicit: bool,
    pub allow_kv_quality_loss: bool,
    pub force_rerun: bool,
    pub resume: bool,
    pub extended_thermal_test: bool,
    pub repetitions_override: Option<u32>,
    pub n_prompt_override: Option<u32>,
    pub n_gen_override: Option<u32>,
    pub host: String,
    pub port: u16,
}

impl Default for TunerOptions {
    fn default() -> Self {
        Self {
            goal: OptimizationGoal::Fast,
            time_budget_secs: DEFAULT_TIME_BUDGET_SECS,
            time_budget_explicit: false,
            allow_kv_quality_loss: false,
            force_rerun: false,
            resume: false,
            extended_thermal_test: false,
            repetitions_override: None,
            n_prompt_override: None,
            n_gen_override: None,
            host: "127.0.0.1".to_owned(),
            port: 8080,
        }
    }
}

/// Live progress update emitted after each benchmark trial.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TunerProgressEvent {
    pub phase: TunerStep,
    pub completed_trials: u32,
    pub estimated_total_trials: u32,
    pub percent: f64,
    pub elapsed_secs: u64,
    pub budget_secs: u64,
    pub current_candidate_label: String,
    pub baseline_tg: Option<f64>,
    pub best_tg: Option<f64>,
    pub best_pp: Option<f64>,
    pub last_trial: Option<BenchTrial>,
    pub resumed_from_checkpoint: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
}

/// Checkpoint persisted after each trial to allow clean cancellation and resumption.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TunerCheckpoint {
    pub schema: String,
    pub cache_key: BenchCacheKey,
    pub model_path: String,
    pub binary_path: String,
    pub options: TunerOptions,
    pub created_at_unix_ms: u64,
    pub updated_at_unix_ms: u64,
    pub elapsed_ms: u64,
    #[serde(default)]
    pub defaults_attempted: bool,
    #[serde(default)]
    pub defaults_config: Option<EngineConfig>,
    #[serde(default)]
    pub defaults_measurement: Option<BenchMeasurement>,
    pub baseline_config: Option<EngineConfig>,
    pub baseline_measurement: Option<BenchMeasurement>,
    pub current_best_config: Option<EngineConfig>,
    pub current_best_measurement: Option<BenchMeasurement>,
    pub current_step_index: u32,
    pub completed_trials: Vec<BenchTrial>,
    pub tested_signatures: Vec<String>,
    pub oom_ngl_ceiling: Option<u32>,
    #[serde(default)]
    pub last_ok_ngl: Option<u32>,
    #[serde(default)]
    pub step3_batch_done: bool,
    pub warnings: Vec<String>,
}

impl TunerCheckpoint {
    /// Validates checkpoint schema, embedded configs, and finite positive speeds.
    pub fn validate(&self) -> Result<(), CoreError> {
        validate_schema(&self.schema, TUNER_CHECKPOINT_SCHEMA_V2)?;
        if let Some(cfg) = &self.defaults_config {
            cfg.validate_parameters()?;
        }
        if let Some(meas) = &self.defaults_measurement {
            validate_bench_measurement(meas)?;
        }
        if let Some(cfg) = &self.baseline_config {
            cfg.validate_parameters()?;
        }
        if let Some(cfg) = &self.current_best_config {
            cfg.validate_parameters()?;
        }
        if let Some(meas) = &self.baseline_measurement {
            validate_bench_measurement(meas)?;
        }
        if let Some(meas) = &self.current_best_measurement {
            validate_bench_measurement(meas)?;
        }
        for trial in &self.completed_trials {
            trial.config.validate_parameters()?;
            if let Some(meas) = &trial.measurement {
                validate_bench_measurement(meas)?;
            }
        }
        Ok(())
    }

    /// Loads `tuner_checkpoint.json` if present, enforcing size bounds and full validation.
    pub fn load_from_path(path: &Path) -> Result<Option<Self>, CoreError> {
        if !path.is_file() {
            return Ok(None);
        }
        let raw = read_bounded_utf8_file(path, MAX_TUNER_CHECKPOINT_BYTES)?;
        let cp: Self = serde_json::from_str(&raw)?;
        cp.validate()?;
        Ok(Some(cp))
    }

    /// Loads `tuner_checkpoint.json`, preserving newer-schema files untouched (D18), backing up
    /// older-schema checkpoints to `.vN.bak` with an upgrade notice, and quarantining corrupt files
    /// to `.corrupt.*.bak`.
    pub fn load_or_quarantine(path: &Path) -> (Option<Self>, Option<String>) {
        match inspect_state_file_schema(
            path,
            MAX_TUNER_CHECKPOINT_BYTES,
            "tuner_checkpoint",
            2,
            None,
        ) {
            StateFileSchemaStatus::Newer { found_schema, .. } => (
                None,
                Some(format_newer_schema_notice(
                    "tuner_checkpoint.json",
                    &found_schema,
                    TUNER_CHECKPOINT_SCHEMA_V2,
                )),
            ),
            StateFileSchemaStatus::Older {
                found_schema,
                found_version,
                ..
            } => {
                let backup_note = match backup_legacy_schema_file(path, found_version) {
                    Some(bak) => format!(" Backed up legacy file to '{}'.", bak.display()),
                    None => String::new(),
                };
                (
                    None,
                    Some(format!(
                        "tuner_checkpoint.json uses legacy schema '{found_schema}' without llama.cpp defaults baseline; ignored so a fresh run can measure llama.cpp defaults.{backup_note}"
                    )),
                )
            }
            StateFileSchemaStatus::Missing
            | StateFileSchemaStatus::Current
            | StateFileSchemaStatus::CorruptOrInvalid => match Self::load_from_path(path) {
                Ok(cp) => (cp, None),
                Err(err) => {
                    let warning = match quarantine_corrupt_file(path) {
                        Some(bak) => format!(
                            "tuner_checkpoint.json was unreadable or invalid ({err}); backed up to '{}'.",
                            bak.display()
                        ),
                        None => format!("tuner_checkpoint.json was unreadable or invalid ({err})."),
                    };
                    (None, Some(warning))
                }
            },
        }
    }

    /// Atomically persists the checkpoint to `path`, refusing to overwrite newer-schema files (D18).
    pub fn save_to_path(&self, path: &Path) -> Result<(), CoreError> {
        ensure_writable_schema(path, MAX_TUNER_CHECKPOINT_BYTES, "tuner_checkpoint", 2)?;
        self.validate()?;
        let payload = serde_json::to_string_pretty(self)?;
        write_atomic_unique(path, payload.as_bytes())
    }

    /// Removes the checkpoint file if it exists, refusing to delete newer-schema files (D18).
    pub fn remove_file(path: &Path) -> Result<(), CoreError> {
        ensure_writable_schema(path, MAX_TUNER_CHECKPOINT_BYTES, "tuner_checkpoint", 2)?;
        if path.is_file() {
            fs::remove_file(path)?;
        }
        Ok(())
    }
}

/// Generated profile entry backed by benchmark measurements and memory planning.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TunedProfileEntry {
    pub profile: Profile,
    pub recommended_priority: ProcessPriority,
    pub estimated_only: bool,
    pub plan: MemoryPlan,
}

/// Category of alternative recommendation included in the final autotuner report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EstimatedAlternativeKind {
    LowerQuantization,
    QuantizedKvLongContext,
    LightweightCooler,
    CpuOnlyFallback,
    GpuOffload,
}

/// Estimated or measured alternative configuration shown in the final report (Section 6.5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EstimatedAlternative {
    pub kind: EstimatedAlternativeKind,
    pub label: String,
    pub quantization: Option<String>,
    pub estimated_tg_tps: f64,
    pub estimated_pp_tps: f64,
    pub estimated_size_bytes: Option<u64>,
    pub max_context_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_layers: Option<u32>,
    pub is_measured: bool,
    pub fits: bool,
}

/// Final autotuner report returned upon completion (or cache hit).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TunerReport {
    pub schema: String,
    pub cache_key: BenchCacheKey,
    pub cache_key_digest: String,
    pub from_cache: bool,
    pub completed: bool,
    pub budget_exhausted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps_done: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps_total: Option<u32>,
    #[serde(default)]
    pub saved_to_cache: bool,
    pub selected_goal: OptimizationGoal,
    pub model_name: String,
    pub quantization: String,
    pub engine_version: Option<String>,
    pub power_state: Option<PowerState>,
    pub extended_thermal_test: bool,
    pub throttling_detected: bool,
    pub elapsed_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub defaults_config: Option<EngineConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub defaults_pp_tps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub defaults_tg_tps: Option<f64>,
    pub baseline_config: EngineConfig,
    pub baseline_pp_tps: f64,
    pub baseline_tg_tps: f64,
    pub chosen_config: EngineConfig,
    pub chosen_pp_tps: f64,
    pub chosen_tg_tps: f64,
    /// Primary generation delta percentage against the D10 reference (`llama.cpp` defaults when
    /// measured, falling back to SpeedIA's Section 6.6 heuristic when defaults could not fit).
    pub tg_improvement_percent: f64,
    /// Primary prompt-processing delta percentage against the D10 reference.
    pub pp_improvement_percent: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tg_delta_vs_defaults_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pp_delta_vs_defaults_percent: Option<f64>,
    #[serde(default)]
    pub tg_delta_vs_heuristic_percent: f64,
    #[serde(default)]
    pub pp_delta_vs_heuristic_percent: f64,
    #[serde(default)]
    pub defaults_were_already_best: bool,
    pub heuristic_was_already_best: bool,
    pub profiles: Vec<TunedProfileEntry>,
    pub trials: Vec<BenchTrial>,
    pub alternatives: Vec<EstimatedAlternative>,
    pub warnings: Vec<String>,
}

/// Final outcome of [`run_autotune`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum TunerOutcome {
    Completed(Box<TunerReport>),
    Cancelled { checkpoint: Box<TunerCheckpoint> },
}

/// Input bundle passed to [`run_autotune`].
#[derive(Debug, Clone)]
pub struct TunerInput<'a> {
    pub hardware: &'a HardwareFingerprint,
    pub model: &'a ModelInfo,
    pub supported_server_flags: Option<&'a SupportedFlags>,
    pub engine_version: Option<&'a str>,
    pub binary_path: &'a Path,
    pub options: TunerOptions,
    pub cache_path: Option<PathBuf>,
    pub checkpoint_path: Option<PathBuf>,
}

/// Abstraction over `llama-bench` execution so core coordinate descent stays pure & testable.
pub trait BenchRunner {
    fn capabilities(&self) -> &BenchCapabilities;
    fn run_bench(
        &self,
        params: &BenchRunParams,
        remaining_budget: Duration,
    ) -> Result<BenchMeasurement, BenchFailureKind>;
    fn is_cancelled(&self) -> bool;
}

fn with_optional_io_lock<R>(lock: Option<&Mutex<()>>, f: impl FnOnce() -> R) -> R {
    let _guard = lock.map(|m| m.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
    f()
}

/// Runs Section 6.5 coordinate-descent optimization using `runner`, cache, and checkpoints.
pub fn run_autotune<F>(
    input: &TunerInput<'_>,
    runner: &dyn BenchRunner,
    on_progress: F,
) -> Result<TunerOutcome, CoreError>
where
    F: FnMut(TunerProgressEvent),
{
    run_autotune_with_io_lock(input, runner, None, on_progress)
}

/// Runs Section 6.5 coordinate-descent optimization while synchronizing every disk read/write
/// of `bench_cache.json` and `tuner_checkpoint.json` on `bench_io_lock`.
///
/// The lock is acquired strictly around disk operations and never held across `runner.run_bench`.
pub fn run_autotune_with_io_lock<F>(
    input: &TunerInput<'_>,
    runner: &dyn BenchRunner,
    bench_io_lock: Option<&Mutex<()>>,
    mut on_progress: F,
) -> Result<TunerOutcome, CoreError>
where
    F: FnMut(TunerProgressEvent),
{
    let caps = runner.capabilities();
    let engine_ver = input.engine_version.or(caps.version.as_deref());
    let workload = BenchWorkload::for_hardware(input.hardware, &input.options);
    let cache_key = BenchCacheKey::build_full(
        input.model,
        engine_ver,
        &caps.backends,
        input.hardware,
        input.options.allow_kv_quality_loss,
        Some(input.options.goal),
        Some(&workload),
    );

    // 1. Check cache unless forced or resuming.
    let mut initial_warnings: Vec<String> = Vec::new();
    if !input.options.force_rerun
        && !input.options.resume
        && let Some(cache_path) = input.cache_path.as_deref()
    {
        let (store, warn) = with_optional_io_lock(bench_io_lock, || {
            BenchCacheStore::load_or_quarantine(cache_path)
        });
        if let Some(msg) = warn {
            initial_warnings.push(msg);
        }
        if let Some(entry) = store.find(&cache_key).filter(|e| e.complete) {
            let mut cached = entry.report.clone();
            cached.from_cache = true;
            cached.selected_goal = input.options.goal;
            if let Some(matched_profile) = cached
                .profiles
                .iter()
                .find(|p| p.profile.goal == input.options.goal)
            {
                cached.chosen_config = matched_profile.profile.config.clone();
                if let Some(br) = &matched_profile.profile.bench_result {
                    cached.chosen_pp_tps = br.pp_tokens_per_sec;
                    cached.chosen_tg_tps = br.tg_tokens_per_sec;
                }
            }
            on_progress(TunerProgressEvent {
                phase: TunerStep::Completed,
                completed_trials: u32::try_from(cached.trials.len()).unwrap_or(0),
                estimated_total_trials: u32::try_from(cached.trials.len()).unwrap_or(0),
                percent: 100.0,
                elapsed_secs: cached.elapsed_ms / 1000,
                budget_secs: input.options.time_budget_secs,
                current_candidate_label: "Loaded from cache".to_owned(),
                baseline_tg: Some(cached.defaults_tg_tps.unwrap_or(cached.baseline_tg_tps)),
                best_tg: Some(cached.chosen_tg_tps),
                best_pp: Some(cached.chosen_pp_tps),
                last_trial: cached.trials.last().cloned(),
                resumed_from_checkpoint: false,
                notice: None,
            });
            return Ok(TunerOutcome::Completed(Box::new(cached)));
        }
    }

    let initial_budget_secs = input
        .options
        .time_budget_secs
        .clamp(MIN_TIME_BUDGET_SECS, MAX_TIME_BUDGET_SECS);
    let is_adaptive_budget =
        !input.options.time_budget_explicit && initial_budget_secs == DEFAULT_TIME_BUDGET_SECS;
    let budget_secs = Cell::new(initial_budget_secs);

    // Initial heuristic baseline (6.6): start from Fast heuristic so baseline measures full speed.
    let initial_heuristic = suggest_config(
        input.hardware,
        Some(input.model),
        OptimizationGoal::Fast,
        input.supported_server_flags,
        &input.options.host,
        input.options.port,
    );
    let mut base_config = initial_heuristic.config.clone();
    base_config.model_path = input.model.path.clone();

    let f16_plan = plan_memory(
        input.hardware,
        input.model,
        &PlanRequest {
            target_ctx: base_config.ctx_size,
            kv_cache_type: KvCacheType::F16,
            goal: Some(OptimizationGoal::Fast),
        },
    );
    if !f16_plan.fits && caps.supports_kv_cache_type() {
        let q8_plan = plan_memory(
            input.hardware,
            input.model,
            &PlanRequest {
                target_ctx: base_config.ctx_size,
                kv_cache_type: KvCacheType::Q8_0,
                goal: Some(OptimizationGoal::Fast),
            },
        );
        if q8_plan.fits {
            base_config.cache_type_k = Some(KvCacheType::Q8_0);
            base_config.cache_type_v = Some(KvCacheType::Q8_0);
        }
    }

    let thread_cands = thread_candidates(input.hardware);
    let gpu_cands = gpu_layers_candidates(input.hardware, input.model, &f16_plan, &caps.backends);
    let initial_batch_cands = batch_candidates(base_config.ctx_size.unwrap_or(8192));
    let initial_ubatch_cands = batch_candidates(base_config.batch_size.unwrap_or(1024).min(1024));
    let supports_fa = caps.supports_flash_attn();
    let kv_step_applicable =
        caps.supports_kv_cache_type() && (!f16_plan.fits || input.options.allow_kv_quality_loss);

    let mut defaults_config = EngineConfig::new(input.model.path.clone());
    defaults_config.host = input.options.host.clone();
    defaults_config.port = input.options.port;

    // 2. Resume checkpoint if requested & compatible.
    let mut resumed_from_checkpoint = false;
    let loaded_cp = if input.options.resume
        && let Some(cp_path) = input.checkpoint_path.as_deref()
    {
        let (maybe_cp, warn) = with_optional_io_lock(bench_io_lock, || {
            TunerCheckpoint::load_or_quarantine(cp_path)
        });
        if let Some(msg) = warn {
            initial_warnings.push(msg);
        }
        maybe_cp
    } else {
        None
    };
    let current_binary_path = input.binary_path.to_string_lossy();
    let had_loaded_cp = loaded_cp.is_some();
    let mut cp = if let Some(mut loaded) = loaded_cp
        && loaded.cache_key == cache_key
        && (loaded.binary_path == current_binary_path.as_ref()
            || matches!(
                (
                    std::fs::canonicalize(&loaded.binary_path),
                    std::fs::canonicalize(input.binary_path),
                ),
                (Ok(a), Ok(b)) if a == b
            ))
        && loaded.options.goal == input.options.goal
        && loaded.options.allow_kv_quality_loss == input.options.allow_kv_quality_loss
        && loaded.options.extended_thermal_test == input.options.extended_thermal_test
        && loaded.options.repetitions_override == input.options.repetitions_override
        && loaded.options.n_prompt_override == input.options.n_prompt_override
        && loaded.options.n_gen_override == input.options.n_gen_override
    {
        resumed_from_checkpoint = true;
        loaded.warnings.extend(initial_warnings);
        loaded
    } else {
        if had_loaded_cp {
            initial_warnings.push(
                "Ignored incompatible tuner checkpoint (engine binary, backend, or workload options changed)."
                    .to_owned(),
            );
        }
        let now = now_unix_ms();
        TunerCheckpoint {
            schema: TUNER_CHECKPOINT_SCHEMA_V2.to_owned(),
            cache_key: cache_key.clone(),
            model_path: input.model.path.clone(),
            binary_path: current_binary_path.into_owned(),
            options: input.options.clone(),
            created_at_unix_ms: now,
            updated_at_unix_ms: now,
            elapsed_ms: 0,
            defaults_attempted: false,
            defaults_config: None,
            defaults_measurement: None,
            baseline_config: None,
            baseline_measurement: None,
            current_best_config: None,
            current_best_measurement: None,
            current_step_index: 0,
            completed_trials: Vec::new(),
            tested_signatures: Vec::new(),
            oom_ngl_ceiling: None,
            last_ok_ngl: None,
            step3_batch_done: false,
            warnings: initial_warnings,
        }
    };

    let prior_elapsed_ms = cp.elapsed_ms;
    let session_start = Instant::now();
    let total_elapsed_ms = || -> u64 {
        prior_elapsed_ms
            .saturating_add(u64::try_from(session_start.elapsed().as_millis()).unwrap_or(u64::MAX))
    };
    let remaining_budget = || -> Option<Duration> {
        // Grant a fresh budget window on explicit resume so a previously budget-exhausted
        // checkpoint can make progress instead of terminating immediately with zero new trials.
        let used = if resumed_from_checkpoint {
            session_start.elapsed()
        } else {
            Duration::from_millis(total_elapsed_ms())
        };
        Duration::from_secs(budget_secs.get())
            .checked_sub(used)
            .filter(|d| !d.is_zero())
    };

    let mut tested_set: HashSet<String> = cp.tested_signatures.iter().cloned().collect();
    let mut budget_exhausted = false;
    let mut budget_estimated = resumed_from_checkpoint;

    struct ProgressPlan {
        step0_remaining: u32,
        step1_remaining: u32,
        step2_remaining: u32,
        step3a_remaining: u32,
        step3b_remaining: u32,
        step4_remaining: u32,
        step5_remaining: u32,
    }

    impl ProgressPlan {
        fn total_remaining(&self) -> u32 {
            self.step0_remaining
                .saturating_add(self.step1_remaining)
                .saturating_add(self.step2_remaining)
                .saturating_add(self.step3a_remaining)
                .saturating_add(self.step3b_remaining)
                .saturating_add(self.step4_remaining)
                .saturating_add(self.step5_remaining)
        }

        fn planned_total(&self, completed: u32) -> u32 {
            completed.saturating_add(self.total_remaining())
        }

        fn on_trial_completed(&mut self, step: TunerStep) {
            match step {
                TunerStep::Defaults | TunerStep::Baseline => {
                    self.step0_remaining = self.step0_remaining.saturating_sub(1);
                }
                TunerStep::Threads => {
                    self.step1_remaining = self.step1_remaining.saturating_sub(1);
                }
                TunerStep::GpuLayers => {
                    self.step2_remaining = self.step2_remaining.saturating_sub(1);
                }
                TunerStep::BatchSize => {
                    self.step3a_remaining = self.step3a_remaining.saturating_sub(1);
                }
                TunerStep::UbatchSize => {
                    self.step3b_remaining = self.step3b_remaining.saturating_sub(1);
                }
                TunerStep::FlashAttn => {
                    self.step4_remaining = self.step4_remaining.saturating_sub(1);
                }
                TunerStep::KvCache => {
                    self.step5_remaining = self.step5_remaining.saturating_sub(1);
                }
                TunerStep::GeneratingProfiles | TunerStep::Completed | TunerStep::Cancelled => {}
            }
        }

        fn clear_all(&mut self) {
            self.step0_remaining = 0;
            self.step1_remaining = 0;
            self.step2_remaining = 0;
            self.step3a_remaining = 0;
            self.step3b_remaining = 0;
            self.step4_remaining = 0;
            self.step5_remaining = 0;
        }
    }

    let progress_plan = RefCell::new(ProgressPlan {
        step0_remaining: u32::from(!cp.defaults_attempted)
            + u32::from(cp.baseline_measurement.is_none()),
        step1_remaining: if cp.current_step_index <= 1 {
            u32::try_from(thread_cands.len()).unwrap_or(0)
        } else {
            0
        },
        step2_remaining: if cp.current_step_index <= 2 {
            u32::try_from(gpu_cands.len()).unwrap_or(0)
        } else {
            0
        },
        step3a_remaining: if cp.current_step_index <= 3 {
            u32::try_from(initial_batch_cands.len()).unwrap_or(0)
        } else {
            0
        },
        step3b_remaining: if cp.current_step_index <= 3 {
            u32::try_from(initial_ubatch_cands.len()).unwrap_or(0)
        } else {
            0
        },
        step4_remaining: if cp.current_step_index <= 4 && supports_fa {
            1
        } else {
            0
        },
        step5_remaining: if cp.current_step_index <= 5 && kv_step_applicable {
            1
        } else {
            0
        },
    });

    let save_cp = |cp: &mut TunerCheckpoint| {
        cp.updated_at_unix_ms = now_unix_ms();
        cp.elapsed_ms = total_elapsed_ms();
        if let Some(path) = input.checkpoint_path.as_deref()
            && let Err(err) = with_optional_io_lock(bench_io_lock, || cp.save_to_path(path))
        {
            let msg = match err {
                CoreError::NewerSchema {
                    file_name,
                    expected,
                    found,
                } => format_newer_schema_notice(&file_name, &found, &expected),
                other => format!(
                    "Failed to persist tuner checkpoint '{}': {other}",
                    path.display()
                ),
            };
            if !cp.warnings.iter().any(|w| w == &msg) {
                cp.warnings.push(msg);
            }
        }
    };

    let mut emit_progress = |phase: TunerStep,
                             label: String,
                             cp: &TunerCheckpoint,
                             last: Option<BenchTrial>,
                             notice: Option<String>,
                             on_progress: &mut F| {
        if last.is_some() {
            progress_plan.borrow_mut().on_trial_completed(phase);
        }
        let completed = u32::try_from(cp.completed_trials.len()).unwrap_or(u32::MAX);
        let (total, remaining) = {
            let plan = progress_plan.borrow();
            (
                plan.planned_total(completed).max(completed),
                plan.total_remaining(),
            )
        };
        let pct = if total == 0 || (remaining == 0 && completed >= total) {
            100.0
        } else {
            ((f64::from(completed) / f64::from(total)) * 100.0).clamp(0.0, 99.0)
        };
        on_progress(TunerProgressEvent {
            phase,
            completed_trials: completed,
            estimated_total_trials: total,
            percent: pct,
            elapsed_secs: total_elapsed_ms() / 1000,
            budget_secs: budget_secs.get(),
            current_candidate_label: label,
            baseline_tg: cp
                .defaults_measurement
                .as_ref()
                .or(cp.baseline_measurement.as_ref())
                .map(|m| m.tg_tokens_per_sec),
            best_tg: cp
                .current_best_measurement
                .as_ref()
                .map(|m| m.tg_tokens_per_sec),
            best_pp: cp
                .current_best_measurement
                .as_ref()
                .map(|m| m.pp_tokens_per_sec),
            last_trial: last,
            resumed_from_checkpoint,
            notice,
        });
    };

    let maybe_estimate_budget = |meas: &BenchMeasurement,
                                 wall_ms: u64,
                                 cp: &mut TunerCheckpoint,
                                 budget_estimated: &mut bool|
     -> Option<String> {
        if *budget_estimated {
            return None;
        }
        *budget_estimated = true;
        let single_trial_ms = if meas.elapsed_ms > 0 {
            meas.elapsed_ms
        } else {
            wall_ms
        };
        if single_trial_ms == 0 {
            return None;
        }
        let completed = u32::try_from(cp.completed_trials.len()).unwrap_or(0);
        // Subtract 1 because `emit_progress` for this trial has not decremented `step0_remaining` yet.
        let est_total_trials = progress_plan
            .borrow()
            .planned_total(completed)
            .saturating_sub(1)
            .max(completed);
        let trial_secs = (single_trial_ms as f64) / 1000.0;
        let est_total_secs = (trial_secs * f64::from(est_total_trials)).ceil() as u64;
        let prev_budget = budget_secs.get();
        if is_adaptive_budget {
            let adapted = compute_adaptive_budget_secs(est_total_secs);
            if adapted > prev_budget {
                budget_secs.set(adapted);
                cp.options.time_budget_secs = adapted;
            }
        }
        let active_budget = budget_secs.get();
        if est_total_secs > active_budget {
            let suggested = (((est_total_secs as f64) * 1.2).ceil() as u64)
                .clamp(MIN_TIME_BUDGET_SECS, MAX_TIME_BUDGET_SECS);
            let msg = format!(
                "Estimated run time (~{est_total_secs}s for {est_total_trials} steps at ~{trial_secs:.1}s/step) exceeds the {active_budget}s time budget; consider passing --budget-secs {suggested}."
            );
            cp.warnings.push(msg.clone());
            Some(msg)
        } else if active_budget > prev_budget {
            let msg = format!(
                "Estimated run time (~{est_total_secs}s for {est_total_trials} steps at ~{trial_secs:.1}s/step); adapted default time budget from {prev_budget}s to {active_budget}s."
            );
            cp.warnings.push(msg.clone());
            Some(msg)
        } else {
            None
        }
    };

    enum RunTrialAction {
        Continue,
        BudgetExhausted,
        Cancelled,
    }

    #[derive(Clone, Copy)]
    enum StepCriterion {
        Tg,
        Pp,
        Kv,
        NoOpOffload,
    }

    struct StepBest {
        trial_idx: usize,
        config: EngineConfig,
        measurement: BenchMeasurement,
    }

    fn evaluate_step_candidate(
        criterion: StepCriterion,
        cand: &BenchMeasurement,
        step_entry: &BenchMeasurement,
        peak_tg: f64,
        peak_pp: f64,
    ) -> (bool, bool, f64) {
        let tg_ratio = if step_entry.tg_tokens_per_sec > 0.0 {
            (cand.tg_tokens_per_sec / step_entry.tg_tokens_per_sec) - 1.0
        } else {
            0.0
        };
        let pp_ratio = if step_entry.pp_tokens_per_sec > 0.0 {
            (cand.pp_tokens_per_sec / step_entry.pp_tokens_per_sec) - 1.0
        } else {
            0.0
        };
        match criterion {
            StepCriterion::Tg => {
                let guard_ok = cand.pp_tokens_per_sec >= peak_pp * 0.70;
                let eligible = tg_ratio >= NOISE_THRESHOLD_RATIO && guard_ok;
                let is_noise =
                    !eligible && tg_ratio > 0.0 && tg_ratio < NOISE_THRESHOLD_RATIO && guard_ok;
                (eligible, is_noise, cand.tg_tokens_per_sec)
            }
            StepCriterion::Pp => {
                let guard_ok = cand.tg_tokens_per_sec >= peak_tg * 0.97;
                let eligible = pp_ratio >= NOISE_THRESHOLD_RATIO && guard_ok;
                let is_noise =
                    !eligible && pp_ratio > 0.0 && pp_ratio < NOISE_THRESHOLD_RATIO && guard_ok;
                (eligible, is_noise, cand.pp_tokens_per_sec)
            }
            StepCriterion::Kv => {
                let guard_ok = cand.pp_tokens_per_sec >= peak_pp * 0.85;
                let eligible = tg_ratio >= NOISE_THRESHOLD_RATIO && guard_ok;
                let is_noise =
                    !eligible && tg_ratio > 0.0 && tg_ratio < NOISE_THRESHOLD_RATIO && guard_ok;
                (eligible, is_noise, cand.tg_tokens_per_sec)
            }
            StepCriterion::NoOpOffload => {
                // T-07: adopt --no-op-offload only if tg or pp improves >= 3% WITHOUT losing tg speed.
                let no_tg_loss = cand.tg_tokens_per_sec >= step_entry.tg_tokens_per_sec;
                let eligible = no_tg_loss
                    && (tg_ratio >= NOISE_THRESHOLD_RATIO || pp_ratio >= NOISE_THRESHOLD_RATIO);
                let is_noise = !eligible && no_tg_loss && (tg_ratio > 0.0 || pp_ratio > 0.0);
                (eligible, is_noise, cand.tg_tokens_per_sec)
            }
        }
    }

    // Step 0a: llama.cpp defaults (D10 primary comparison baseline — no tuning flags)
    if !cp.defaults_attempted {
        if runner.is_cancelled() {
            save_cp(&mut cp);
            return Ok(TunerOutcome::Cancelled {
                checkpoint: Box::new(cp),
            });
        }
        let Some(rem) = remaining_budget() else {
            return Err(CoreError::Validation(
                "autotuner time budget exhausted before llama.cpp defaults measurement".to_owned(),
            ));
        };
        let label = "llama.cpp defaults".to_owned();
        emit_progress(
            TunerStep::Defaults,
            label.clone(),
            &cp,
            None,
            None,
            &mut on_progress,
        );

        let sig = config_bench_signature(&defaults_config);
        let params = BenchRunParams::from_config_with_layers(
            &defaults_config,
            &workload,
            Some(input.model.metadata.n_layer),
        );
        let trial_budget = rem.min(Duration::from_secs(DEFAULT_TRIAL_TIMEOUT_SECS));
        let trial_started = Instant::now();
        match runner.run_bench(&params, trial_budget) {
            Ok(meas) => {
                let wall_ms = u64::try_from(trial_started.elapsed().as_millis()).unwrap_or(0);
                tested_set.insert(sig.clone());
                cp.tested_signatures.push(sig);
                let trial = BenchTrial {
                    step: TunerStep::Defaults,
                    candidate_label: label.clone(),
                    config: defaults_config.clone(),
                    measurement: Some(meas.clone()),
                    outcome: TrialOutcome::Baseline,
                    tg_delta_percent: Some(0.0),
                    pp_delta_percent: Some(0.0),
                    note: None,
                };
                cp.defaults_attempted = true;
                cp.defaults_config = Some(defaults_config.clone());
                cp.defaults_measurement = Some(meas.clone());
                cp.current_best_config = Some(defaults_config.clone());
                cp.current_best_measurement = Some(meas.clone());
                cp.completed_trials.push(trial.clone());
                let budget_notice =
                    maybe_estimate_budget(&meas, wall_ms, &mut cp, &mut budget_estimated);
                save_cp(&mut cp);
                emit_progress(
                    TunerStep::Defaults,
                    label,
                    &cp,
                    Some(trial),
                    budget_notice,
                    &mut on_progress,
                );
            }
            Err(BenchFailureKind::Cancelled) => {
                save_cp(&mut cp);
                return Ok(TunerOutcome::Cancelled {
                    checkpoint: Box::new(cp),
                });
            }
            Err(BenchFailureKind::OutOfMemory { detail }) => {
                tested_set.insert(sig.clone());
                cp.tested_signatures.push(sig);
                let trial = BenchTrial {
                    step: TunerStep::Defaults,
                    candidate_label: label.clone(),
                    config: defaults_config.clone(),
                    measurement: None,
                    outcome: TrialOutcome::OutOfMemory,
                    tg_delta_percent: None,
                    pp_delta_percent: None,
                    note: Some(detail),
                };
                cp.defaults_attempted = true;
                cp.warnings.push(
                    "llama.cpp defaults ran out of memory; falling back to SpeedIA heuristic baseline."
                        .to_owned(),
                );
                cp.completed_trials.push(trial.clone());
                save_cp(&mut cp);
                emit_progress(
                    TunerStep::Defaults,
                    label,
                    &cp,
                    Some(trial),
                    None,
                    &mut on_progress,
                );
            }
            Err(BenchFailureKind::Timeout) => {
                if remaining_budget().is_none() {
                    save_cp(&mut cp);
                    return Err(CoreError::Validation(
                        "autotuner timed out during llama.cpp defaults benchmark".to_owned(),
                    ));
                }
                tested_set.insert(sig.clone());
                cp.tested_signatures.push(sig);
                let detail = format!(
                    "Candidate '{label}' exceeded the {DEFAULT_TRIAL_TIMEOUT_SECS}s per-trial timeout; skipped."
                );
                cp.warnings.push(detail.clone());
                let trial = BenchTrial {
                    step: TunerStep::Defaults,
                    candidate_label: label.clone(),
                    config: defaults_config.clone(),
                    measurement: None,
                    outcome: TrialOutcome::Failed,
                    tg_delta_percent: None,
                    pp_delta_percent: None,
                    note: Some(detail),
                };
                cp.defaults_attempted = true;
                cp.completed_trials.push(trial.clone());
                save_cp(&mut cp);
                emit_progress(
                    TunerStep::Defaults,
                    label,
                    &cp,
                    Some(trial),
                    None,
                    &mut on_progress,
                );
            }
            Err(err) => {
                save_cp(&mut cp);
                return Err(CoreError::Validation(err.to_string()));
            }
        }
    }

    // Step 0b: SpeedIA 6.6 heuristic baseline
    if cp.baseline_measurement.is_none() && !budget_exhausted {
        let mut candidate = base_config.clone();
        loop {
            if runner.is_cancelled() {
                save_cp(&mut cp);
                return Ok(TunerOutcome::Cancelled {
                    checkpoint: Box::new(cp),
                });
            }
            let sig = config_bench_signature(&candidate);
            if tested_set.contains(&sig)
                && let Some(dm) = cp.defaults_measurement.clone()
            {
                cp.baseline_config = Some(candidate.clone());
                cp.baseline_measurement = Some(dm);
                cp.last_ok_ngl = candidate.gpu_layers;
                cp.current_step_index = 1;
                progress_plan.borrow_mut().step0_remaining = 0;
                save_cp(&mut cp);
                break;
            }
            let Some(rem) = remaining_budget() else {
                if cp.defaults_measurement.is_some() {
                    budget_exhausted = true;
                    save_cp(&mut cp);
                    break;
                }
                return Err(CoreError::Validation(
                    "autotuner time budget exhausted before baseline measurement".to_owned(),
                ));
            };
            let label = format!("Baseline ({})", config_summary(&candidate));
            emit_progress(
                TunerStep::Baseline,
                label.clone(),
                &cp,
                None,
                None,
                &mut on_progress,
            );

            let params = BenchRunParams::from_config_with_layers(
                &candidate,
                &workload,
                Some(input.model.metadata.n_layer),
            );
            let trial_budget = rem.min(Duration::from_secs(DEFAULT_TRIAL_TIMEOUT_SECS));
            let trial_started = Instant::now();
            match runner.run_bench(&params, trial_budget) {
                Ok(meas) => {
                    let wall_ms = u64::try_from(trial_started.elapsed().as_millis()).unwrap_or(0);
                    tested_set.insert(sig.clone());
                    cp.tested_signatures.push(sig);
                    let (outcome, tg_delta, pp_delta) =
                        if let Some(ref dm) = cp.defaults_measurement {
                            let tg_d = pct_delta(meas.tg_tokens_per_sec, dm.tg_tokens_per_sec);
                            let pp_d = pct_delta(meas.pp_tokens_per_sec, dm.pp_tokens_per_sec);
                            let (elig_tg, noise_tg, _) = evaluate_step_candidate(
                                StepCriterion::Tg,
                                &meas,
                                dm,
                                dm.tg_tokens_per_sec,
                                dm.pp_tokens_per_sec,
                            );
                            let (elig_pp, noise_pp, _) =
                                if input.options.goal == OptimizationGoal::LongContext {
                                    evaluate_step_candidate(
                                        StepCriterion::Pp,
                                        &meas,
                                        dm,
                                        dm.tg_tokens_per_sec,
                                        dm.pp_tokens_per_sec,
                                    )
                                } else {
                                    (false, false, 0.0)
                                };
                            if elig_tg || elig_pp {
                                cp.current_best_config = Some(candidate.clone());
                                cp.current_best_measurement = Some(meas.clone());
                                (TrialOutcome::Accepted, tg_d, pp_d)
                            } else if noise_tg || noise_pp {
                                (TrialOutcome::RejectedNoise, tg_d, pp_d)
                            } else {
                                (TrialOutcome::RejectedSlower, tg_d, pp_d)
                            }
                        } else {
                            cp.current_best_config = Some(candidate.clone());
                            cp.current_best_measurement = Some(meas.clone());
                            (TrialOutcome::Baseline, 0.0, 0.0)
                        };
                    let trial = BenchTrial {
                        step: TunerStep::Baseline,
                        candidate_label: label.clone(),
                        config: candidate.clone(),
                        measurement: Some(meas.clone()),
                        outcome,
                        tg_delta_percent: Some(tg_delta),
                        pp_delta_percent: Some(pp_delta),
                        note: None,
                    };
                    cp.baseline_config = Some(candidate.clone());
                    cp.baseline_measurement = Some(meas.clone());
                    cp.last_ok_ngl = candidate.gpu_layers;
                    cp.current_step_index = 1;
                    cp.completed_trials.push(trial.clone());
                    let budget_notice =
                        maybe_estimate_budget(&meas, wall_ms, &mut cp, &mut budget_estimated);
                    save_cp(&mut cp);
                    emit_progress(
                        TunerStep::Baseline,
                        label,
                        &cp,
                        Some(trial),
                        budget_notice,
                        &mut on_progress,
                    );
                    break;
                }
                Err(BenchFailureKind::Cancelled) => {
                    save_cp(&mut cp);
                    return Ok(TunerOutcome::Cancelled {
                        checkpoint: Box::new(cp),
                    });
                }
                Err(BenchFailureKind::OutOfMemory { detail }) => {
                    tested_set.insert(sig.clone());
                    cp.tested_signatures.push(sig);
                    cp.completed_trials.push(BenchTrial {
                        step: TunerStep::Baseline,
                        candidate_label: label,
                        config: candidate.clone(),
                        measurement: None,
                        outcome: TrialOutcome::OutOfMemory,
                        tg_delta_percent: None,
                        pp_delta_percent: None,
                        note: Some(detail.clone()),
                    });
                    let has_gpu_backend =
                        caps.backends.iter().any(|b| !b.eq_ignore_ascii_case("cpu"))
                            || input.hardware.gpus.iter().any(|g| {
                                g.backend
                                    .as_option()
                                    .is_some_and(|b| !b.eq_ignore_ascii_case("cpu"))
                            })
                            || input.hardware.best_integrated_gpu().is_some();
                    if let Some(ngl) = candidate.gpu_layers.filter(|&n| n > 0) {
                        cp.oom_ngl_ceiling =
                            Some(cp.oom_ngl_ceiling.map_or(ngl, |prev| prev.min(ngl)));
                        let next_ngl = if ngl > 1 { ngl / 2 } else { 0 };
                        candidate.gpu_layers = Some(next_ngl);
                        cp.warnings.push(format!(
                            "Baseline OOM with -ngl {ngl}; retrying baseline with -ngl {next_ngl}."
                        ));
                        save_cp(&mut cp);
                        continue;
                    } else if candidate.gpu_layers.is_none() && has_gpu_backend {
                        candidate.gpu_layers = Some(0);
                        cp.warnings.push(
                            "Baseline OOM with default GPU offload; retrying baseline with -ngl 0."
                                .to_owned(),
                        );
                        save_cp(&mut cp);
                        continue;
                    } else if candidate.cache_type_k.is_none_or(|k| k == KvCacheType::F16)
                        && caps.supports_kv_cache_type()
                    {
                        candidate.cache_type_k = Some(KvCacheType::Q8_0);
                        candidate.cache_type_v = Some(KvCacheType::Q8_0);
                        cp.warnings.push(
                            "Baseline OOM with f16 KV cache; retrying with q8_0 KV cache."
                                .to_owned(),
                        );
                        save_cp(&mut cp);
                        continue;
                    } else if cp.defaults_measurement.is_some() {
                        cp.warnings.push(format!(
                            "SpeedIA heuristic baseline ran out of memory ({detail}); continuing from llama.cpp defaults."
                        ));
                        cp.current_step_index = 1;
                        progress_plan.borrow_mut().step0_remaining = 0;
                        save_cp(&mut cp);
                        break;
                    } else {
                        save_cp(&mut cp);
                        return Err(CoreError::Validation(format!(
                            "model could not fit in memory during baseline benchmark: {detail}"
                        )));
                    }
                }
                Err(BenchFailureKind::Timeout) => {
                    if cp.defaults_measurement.is_some() && remaining_budget().is_none() {
                        budget_exhausted = true;
                        save_cp(&mut cp);
                        break;
                    }
                    save_cp(&mut cp);
                    return Err(CoreError::Validation(
                        "autotuner timed out during baseline benchmark".to_owned(),
                    ));
                }
                Err(err) => {
                    save_cp(&mut cp);
                    return Err(CoreError::Validation(err.to_string()));
                }
            }
        }
    }

    let defaults_meas = cp.defaults_measurement.clone();
    let defaults_cfg_measured = cp.defaults_config.clone();
    let baseline_config = cp
        .baseline_config
        .clone()
        .or_else(|| defaults_cfg_measured.clone())
        .ok_or_else(|| CoreError::Validation("missing baseline config".to_owned()))?;
    let baseline_meas = cp
        .baseline_measurement
        .clone()
        .or_else(|| defaults_meas.clone())
        .ok_or_else(|| CoreError::Validation("missing baseline measurement".to_owned()))?;

    let mut best_config = cp
        .current_best_config
        .clone()
        .unwrap_or_else(|| baseline_config.clone());
    let mut best_meas = cp
        .current_best_measurement
        .clone()
        .unwrap_or_else(|| baseline_meas.clone());

    // Track global best tg/pp across steps so multi-step tolerances cannot accumulate drift.
    let (mut peak_tg, mut peak_pp) = cp
        .completed_trials
        .iter()
        .filter(|t| matches!(t.outcome, TrialOutcome::Baseline | TrialOutcome::Accepted))
        .filter_map(|t| t.measurement.as_ref())
        .fold(
            (best_meas.tg_tokens_per_sec, best_meas.pp_tokens_per_sec),
            |(tg, pp), m| (tg.max(m.tg_tokens_per_sec), pp.max(m.pp_tokens_per_sec)),
        );

    fn commit_step_best(
        step_best: Option<StepBest>,
        best_config: &mut EngineConfig,
        best_meas: &mut BenchMeasurement,
        peak_tg: &mut f64,
        peak_pp: &mut f64,
        cp: &mut TunerCheckpoint,
    ) {
        if let Some(winner) = step_best {
            *best_config = winner.config;
            *best_meas = winner.measurement;
            *peak_tg = peak_tg.max(best_meas.tg_tokens_per_sec);
            *peak_pp = peak_pp.max(best_meas.pp_tokens_per_sec);
            cp.current_best_config = Some(best_config.clone());
            cp.current_best_measurement = Some(best_meas.clone());
        }
    }

    type ProgressEmitter<'a, F> = &'a mut dyn FnMut(
        TunerStep,
        String,
        &TunerCheckpoint,
        Option<BenchTrial>,
        Option<String>,
        &mut F,
    );

    struct TrialDispatchResult {
        action: RunTrialAction,
        failure: Option<BenchFailureKind>,
        executed: bool,
        improved: bool,
    }

    #[allow(clippy::too_many_arguments)]
    fn try_candidate<F>(
        step: TunerStep,
        label: String,
        candidate: EngineConfig,
        criterion: StepCriterion,
        step_entry_meas: &BenchMeasurement,
        peak_tg: f64,
        peak_pp: f64,
        step_best: &mut Option<StepBest>,
        workload: &BenchWorkload,
        model_n_layers: u32,
        runner: &dyn BenchRunner,
        cp: &mut TunerCheckpoint,
        tested_set: &mut HashSet<String>,
        remaining_budget: &dyn Fn() -> Option<Duration>,
        save_cp: &dyn Fn(&mut TunerCheckpoint),
        emit_progress: ProgressEmitter<'_, F>,
        on_progress: &mut F,
    ) -> TrialDispatchResult
    where
        F: FnMut(TunerProgressEvent),
    {
        if runner.is_cancelled() {
            save_cp(cp);
            return TrialDispatchResult {
                action: RunTrialAction::Cancelled,
                failure: None,
                executed: false,
                improved: false,
            };
        }
        let sig = config_bench_signature(&candidate);
        if tested_set.contains(&sig) {
            return TrialDispatchResult {
                action: RunTrialAction::Continue,
                failure: None,
                executed: false,
                improved: false,
            };
        }
        let Some(rem) = remaining_budget() else {
            return TrialDispatchResult {
                action: RunTrialAction::BudgetExhausted,
                failure: None,
                executed: false,
                improved: false,
            };
        };

        emit_progress(step, label.clone(), cp, None, None, on_progress);
        let params =
            BenchRunParams::from_config_with_layers(&candidate, workload, Some(model_n_layers));
        let trial_budget = rem.min(Duration::from_secs(DEFAULT_TRIAL_TIMEOUT_SECS));
        match runner.run_bench(&params, trial_budget) {
            Ok(meas) => {
                tested_set.insert(sig.clone());
                cp.tested_signatures.push(sig);
                let tg_delta = pct_delta(meas.tg_tokens_per_sec, step_entry_meas.tg_tokens_per_sec);
                let pp_delta = pct_delta(meas.pp_tokens_per_sec, step_entry_meas.pp_tokens_per_sec);
                let (eligible, is_noise, score) =
                    evaluate_step_candidate(criterion, &meas, step_entry_meas, peak_tg, peak_pp);

                let prev_best_score = step_best.as_ref().map(|b| match criterion {
                    StepCriterion::Pp => b.measurement.pp_tokens_per_sec,
                    StepCriterion::Tg | StepCriterion::Kv | StepCriterion::NoOpOffload => {
                        b.measurement.tg_tokens_per_sec
                    }
                });

                let outcome = if eligible && prev_best_score.is_none_or(|prev| score > prev) {
                    if let Some(prev) = step_best.as_ref()
                        && let Some(prev_trial) = cp.completed_trials.get_mut(prev.trial_idx)
                    {
                        prev_trial.outcome = TrialOutcome::RejectedSlower;
                    }
                    let trial_idx = cp.completed_trials.len();
                    *step_best = Some(StepBest {
                        trial_idx,
                        config: candidate.clone(),
                        measurement: meas.clone(),
                    });
                    TrialOutcome::Accepted
                } else if is_noise {
                    TrialOutcome::RejectedNoise
                } else {
                    TrialOutcome::RejectedSlower
                };
                let improved = outcome == TrialOutcome::Accepted;
                let trial = BenchTrial {
                    step,
                    candidate_label: label.clone(),
                    config: candidate,
                    measurement: Some(meas),
                    outcome,
                    tg_delta_percent: Some(tg_delta),
                    pp_delta_percent: Some(pp_delta),
                    note: None,
                };
                cp.completed_trials.push(trial.clone());
                save_cp(cp);
                emit_progress(step, label, cp, Some(trial), None, on_progress);
                TrialDispatchResult {
                    action: RunTrialAction::Continue,
                    failure: None,
                    executed: true,
                    improved,
                }
            }
            Err(BenchFailureKind::Cancelled) => {
                save_cp(cp);
                TrialDispatchResult {
                    action: RunTrialAction::Cancelled,
                    failure: Some(BenchFailureKind::Cancelled),
                    executed: false,
                    improved: false,
                }
            }
            Err(BenchFailureKind::Timeout) => {
                if remaining_budget().is_none() {
                    save_cp(cp);
                    TrialDispatchResult {
                        action: RunTrialAction::BudgetExhausted,
                        failure: Some(BenchFailureKind::Timeout),
                        executed: false,
                        improved: false,
                    }
                } else {
                    tested_set.insert(sig.clone());
                    cp.tested_signatures.push(sig);
                    let detail = format!(
                        "Candidate '{label}' exceeded the {DEFAULT_TRIAL_TIMEOUT_SECS}s per-trial timeout; skipped."
                    );
                    cp.warnings.push(detail.clone());
                    let trial = BenchTrial {
                        step,
                        candidate_label: label.clone(),
                        config: candidate,
                        measurement: None,
                        outcome: TrialOutcome::Failed,
                        tg_delta_percent: None,
                        pp_delta_percent: None,
                        note: Some(detail),
                    };
                    cp.completed_trials.push(trial.clone());
                    save_cp(cp);
                    emit_progress(step, label, cp, Some(trial), None, on_progress);
                    TrialDispatchResult {
                        action: RunTrialAction::Continue,
                        failure: Some(BenchFailureKind::Timeout),
                        executed: true,
                        improved: false,
                    }
                }
            }
            Err(BenchFailureKind::OutOfMemory { detail }) => {
                tested_set.insert(sig.clone());
                cp.tested_signatures.push(sig);
                let trial = BenchTrial {
                    step,
                    candidate_label: label.clone(),
                    config: candidate,
                    measurement: None,
                    outcome: TrialOutcome::OutOfMemory,
                    tg_delta_percent: None,
                    pp_delta_percent: None,
                    note: Some(detail.clone()),
                };
                cp.completed_trials.push(trial.clone());
                save_cp(cp);
                emit_progress(step, label, cp, Some(trial), None, on_progress);
                TrialDispatchResult {
                    action: RunTrialAction::Continue,
                    failure: Some(BenchFailureKind::OutOfMemory { detail }),
                    executed: true,
                    improved: false,
                }
            }
            Err(err) => {
                tested_set.insert(sig.clone());
                cp.tested_signatures.push(sig);
                let detail = err.to_string();
                let trial = BenchTrial {
                    step,
                    candidate_label: label.clone(),
                    config: candidate,
                    measurement: None,
                    outcome: TrialOutcome::Failed,
                    tg_delta_percent: None,
                    pp_delta_percent: None,
                    note: Some(detail),
                };
                cp.completed_trials.push(trial.clone());
                save_cp(cp);
                emit_progress(step, label, cp, Some(trial), None, on_progress);
                TrialDispatchResult {
                    action: RunTrialAction::Continue,
                    failure: Some(err),
                    executed: true,
                    improved: false,
                }
            }
        }
    }

    let model_n_layers = input.model.metadata.n_layer;

    // Step 1: Threads (up to 3 focused candidates; early-stop after 2 consecutive non-improving)
    if cp.current_step_index <= 1 && !budget_exhausted {
        let step_entry_config = best_config.clone();
        let step_entry_meas = best_meas.clone();
        let mut step_best: Option<StepBest> = None;
        let mut consecutive_non_improving = 0_u32;
        let mut step1_cands = thread_cands;
        // When llama.cpp defaults won Step 0 (threads=None, which llama.cpp defaults to physical
        // cores), probe the distinct thread counts (half-phys, logical) before re-testing the
        // heuristic physical count so early-stopping does not spend a slot on the implicit default.
        if step_entry_config.threads.is_none()
            && let Some(heur_t) = base_config.threads
            && let Some(pos) = step1_cands.iter().position(|&v| v == heur_t)
        {
            let v = step1_cands.remove(pos);
            step1_cands.push(v);
        }
        let step1_runnable = step1_cands
            .iter()
            .filter(|&&t| {
                let mut cand = step_entry_config.clone();
                cand.threads = Some(t);
                !tested_set.contains(&config_bench_signature(&cand))
            })
            .count();
        progress_plan.borrow_mut().step1_remaining = u32::try_from(step1_runnable).unwrap_or(0);
        for t in step1_cands {
            let mut cand = step_entry_config.clone();
            cand.threads = Some(t);
            let res = try_candidate(
                TunerStep::Threads,
                format!("Threads: -t {t}"),
                cand,
                StepCriterion::Tg,
                &step_entry_meas,
                peak_tg,
                peak_pp,
                &mut step_best,
                &workload,
                model_n_layers,
                runner,
                &mut cp,
                &mut tested_set,
                &remaining_budget,
                &save_cp,
                &mut emit_progress,
                &mut on_progress,
            );
            match res.action {
                RunTrialAction::Continue => {
                    if res.executed {
                        if res.improved {
                            consecutive_non_improving = 0;
                        } else {
                            consecutive_non_improving += 1;
                            if consecutive_non_improving >= MAX_CONSECUTIVE_NON_IMPROVING {
                                break;
                            }
                        }
                    }
                }
                RunTrialAction::BudgetExhausted => {
                    budget_exhausted = true;
                    break;
                }
                RunTrialAction::Cancelled => {
                    commit_step_best(
                        step_best,
                        &mut best_config,
                        &mut best_meas,
                        &mut peak_tg,
                        &mut peak_pp,
                        &mut cp,
                    );
                    save_cp(&mut cp);
                    return Ok(TunerOutcome::Cancelled {
                        checkpoint: Box::new(cp),
                    });
                }
            }
        }
        commit_step_best(
            step_best,
            &mut best_config,
            &mut best_meas,
            &mut peak_tg,
            &mut peak_pp,
            &mut cp,
        );
        if !budget_exhausted {
            cp.current_step_index = 2;
            progress_plan.borrow_mut().step1_remaining = 0;
        }
        save_cp(&mut cp);
    }

    // Step 2: GPU Layers (0, half, max_fitting) with persisted last_ok_ngl, OOM ceiling & bisection
    if cp.current_step_index <= 2 && !budget_exhausted {
        let step_entry_config = best_config.clone();
        let step_entry_meas = best_meas.clone();
        let mut step_best: Option<StepBest> = None;
        let mut last_ok_ngl = cp
            .last_ok_ngl
            .unwrap_or_else(|| step_entry_config.gpu_layers.unwrap_or(0));

        let mut step2_cands = gpu_cands;
        if let Some(ceil) = cp.oom_ngl_ceiling
            && last_ok_ngl < ceil
        {
            let mid = last_ok_ngl.midpoint(ceil);
            if mid > last_ok_ngl && mid < ceil {
                step2_cands.push(mid);
                step2_cands.sort_unstable();
                step2_cands.dedup();
            }
        }
        let step2_runnable = step2_cands
            .iter()
            .filter(|&&ngl| {
                if cp.oom_ngl_ceiling.is_some_and(|ceil| ngl >= ceil) {
                    return false;
                }
                let mut cand = step_entry_config.clone();
                cand.gpu_layers = Some(ngl);
                !tested_set.contains(&config_bench_signature(&cand))
            })
            .count();
        progress_plan.borrow_mut().step2_remaining = u32::try_from(step2_runnable).unwrap_or(0);

        for ngl in step2_cands {
            if cp.oom_ngl_ceiling.is_some_and(|ceil| ngl >= ceil) {
                continue;
            }
            let mut cand = step_entry_config.clone();
            cand.gpu_layers = Some(ngl);
            let res = try_candidate(
                TunerStep::GpuLayers,
                format!("GPU layers: -ngl {ngl}"),
                cand,
                StepCriterion::Tg,
                &step_entry_meas,
                peak_tg,
                peak_pp,
                &mut step_best,
                &workload,
                model_n_layers,
                runner,
                &mut cp,
                &mut tested_set,
                &remaining_budget,
                &save_cp,
                &mut emit_progress,
                &mut on_progress,
            );
            match res.action {
                RunTrialAction::Continue => {
                    if let Some(BenchFailureKind::OutOfMemory { .. }) = res.failure {
                        cp.oom_ngl_ceiling =
                            Some(cp.oom_ngl_ceiling.map_or(ngl, |prev| prev.min(ngl)));
                        cp.warnings.push(format!(
                            "Discarded -ngl {ngl} after out-of-memory error; backing off."
                        ));
                        let mut hi = ngl;
                        for _ in 0..3 {
                            let mid = last_ok_ngl.midpoint(hi);
                            if mid <= last_ok_ngl || mid >= hi {
                                break;
                            }
                            let mut backoff = step_entry_config.clone();
                            backoff.gpu_layers = Some(mid);
                            let b_res = try_candidate(
                                TunerStep::GpuLayers,
                                format!("GPU layers backoff: -ngl {mid}"),
                                backoff,
                                StepCriterion::Tg,
                                &step_entry_meas,
                                peak_tg,
                                peak_pp,
                                &mut step_best,
                                &workload,
                                model_n_layers,
                                runner,
                                &mut cp,
                                &mut tested_set,
                                &remaining_budget,
                                &save_cp,
                                &mut emit_progress,
                                &mut on_progress,
                            );
                            match b_res.action {
                                RunTrialAction::Continue => {
                                    if let Some(BenchFailureKind::OutOfMemory { .. }) =
                                        b_res.failure
                                    {
                                        cp.oom_ngl_ceiling = Some(
                                            cp.oom_ngl_ceiling.map_or(mid, |prev| prev.min(mid)),
                                        );
                                        hi = mid;
                                    } else if b_res.failure.is_none() {
                                        last_ok_ngl = last_ok_ngl.max(mid);
                                        cp.last_ok_ngl = Some(last_ok_ngl);
                                        break;
                                    } else {
                                        break;
                                    }
                                }
                                RunTrialAction::BudgetExhausted => {
                                    budget_exhausted = true;
                                    break;
                                }
                                RunTrialAction::Cancelled => {
                                    commit_step_best(
                                        step_best,
                                        &mut best_config,
                                        &mut best_meas,
                                        &mut peak_tg,
                                        &mut peak_pp,
                                        &mut cp,
                                    );
                                    save_cp(&mut cp);
                                    return Ok(TunerOutcome::Cancelled {
                                        checkpoint: Box::new(cp),
                                    });
                                }
                            }
                        }
                        if budget_exhausted {
                            break;
                        }
                    } else if res.failure.is_none() && res.executed {
                        last_ok_ngl = last_ok_ngl.max(ngl);
                        cp.last_ok_ngl = Some(last_ok_ngl);
                    }
                }
                RunTrialAction::BudgetExhausted => {
                    budget_exhausted = true;
                    break;
                }
                RunTrialAction::Cancelled => {
                    commit_step_best(
                        step_best,
                        &mut best_config,
                        &mut best_meas,
                        &mut peak_tg,
                        &mut peak_pp,
                        &mut cp,
                    );
                    save_cp(&mut cp);
                    return Ok(TunerOutcome::Cancelled {
                        checkpoint: Box::new(cp),
                    });
                }
            }
        }
        commit_step_best(
            step_best,
            &mut best_config,
            &mut best_meas,
            &mut peak_tg,
            &mut peak_pp,
            &mut cp,
        );

        // Step 2b (T-07): When -ngl 0 won on a GPU backend, probe catalog param `no_op_offload`
        // to see whether disabling host-to-GPU op offloading improves tg or pp >= 3% without losing tg.
        let has_gpu_backend = caps.backends.iter().any(|b| !b.eq_ignore_ascii_case("cpu"))
            || input.hardware.gpus.iter().any(|g| {
                g.backend
                    .as_option()
                    .is_some_and(|b| !b.eq_ignore_ascii_case("cpu"))
            })
            || input.hardware.best_integrated_gpu().is_some();
        if !budget_exhausted
            && has_gpu_backend
            && best_config.gpu_layers == Some(0)
            && !best_config.no_op_offload
            && let Some(no_op_spec) = ParamCatalog::default_catalog().get("no_op_offload")
        {
            let server_supports_no_op = input
                .supported_server_flags
                .is_none_or(|sf| no_op_spec.aliases.iter().any(|alias| sf.supports(alias)));
            if caps.supports_no_op_offload() && server_supports_no_op {
                let mut cand = best_config.clone();
                cand.no_op_offload = true;
                if !tested_set.contains(&config_bench_signature(&cand)) {
                    progress_plan.borrow_mut().step2_remaining = 1;
                    let nopo_entry_meas = best_meas.clone();
                    let mut nopo_best: Option<StepBest> = None;
                    let res = try_candidate(
                        TunerStep::GpuLayers,
                        format!("Host op offload: {}", no_op_spec.flag),
                        cand,
                        StepCriterion::NoOpOffload,
                        &nopo_entry_meas,
                        peak_tg,
                        peak_pp,
                        &mut nopo_best,
                        &workload,
                        model_n_layers,
                        runner,
                        &mut cp,
                        &mut tested_set,
                        &remaining_budget,
                        &save_cp,
                        &mut emit_progress,
                        &mut on_progress,
                    );
                    commit_step_best(
                        nopo_best,
                        &mut best_config,
                        &mut best_meas,
                        &mut peak_tg,
                        &mut peak_pp,
                        &mut cp,
                    );
                    match res.action {
                        RunTrialAction::Continue => {}
                        RunTrialAction::BudgetExhausted => {
                            budget_exhausted = true;
                        }
                        RunTrialAction::Cancelled => {
                            save_cp(&mut cp);
                            return Ok(TunerOutcome::Cancelled {
                                checkpoint: Box::new(cp),
                            });
                        }
                    }
                }
            } else {
                let warn = format!(
                    "Skipped {} candidate after -ngl 0 because this llama.cpp build does not advertise it.",
                    no_op_spec.flag
                );
                if !cp.warnings.iter().any(|w| w == &warn) {
                    cp.warnings.push(warn);
                }
            }
        }

        if !budget_exhausted {
            cp.current_step_index = 3;
            progress_plan.borrow_mut().step2_remaining = 0;
        }
        save_cp(&mut cp);
    }

    // Step 3: Batch (-b) and Ubatch (-ub) with early-stop after 2 consecutive non-improving trials
    if cp.current_step_index <= 3 && !budget_exhausted {
        if !cp.step3_batch_done {
            let step_entry_config = best_config.clone();
            let step_entry_meas = best_meas.clone();
            let mut step_best: Option<StepBest> = None;
            let ctx_cap = step_entry_config.ctx_size.unwrap_or(8192);
            let b_cands = batch_candidates(ctx_cap);
            let step3a_runnable = b_cands
                .iter()
                .filter(|&&b| {
                    let mut cand = step_entry_config.clone();
                    cand.batch_size = Some(b);
                    if cand.ubatch_size.unwrap_or(512) > b {
                        cand.ubatch_size = Some(b);
                    }
                    !tested_set.contains(&config_bench_signature(&cand))
                })
                .count();
            progress_plan.borrow_mut().step3a_remaining =
                u32::try_from(step3a_runnable).unwrap_or(0);
            let mut consecutive_non_improving = 0_u32;
            for b in b_cands {
                let mut cand = step_entry_config.clone();
                cand.batch_size = Some(b);
                if cand.ubatch_size.unwrap_or(512) > b {
                    cand.ubatch_size = Some(b);
                }
                let res = try_candidate(
                    TunerStep::BatchSize,
                    format!("Batch size: -b {b}"),
                    cand,
                    StepCriterion::Pp,
                    &step_entry_meas,
                    peak_tg,
                    peak_pp,
                    &mut step_best,
                    &workload,
                    model_n_layers,
                    runner,
                    &mut cp,
                    &mut tested_set,
                    &remaining_budget,
                    &save_cp,
                    &mut emit_progress,
                    &mut on_progress,
                );
                match res.action {
                    RunTrialAction::Continue => {
                        if res.executed {
                            if res.improved {
                                consecutive_non_improving = 0;
                            } else {
                                consecutive_non_improving += 1;
                                if consecutive_non_improving >= MAX_CONSECUTIVE_NON_IMPROVING {
                                    break;
                                }
                            }
                        }
                    }
                    RunTrialAction::BudgetExhausted => {
                        budget_exhausted = true;
                        break;
                    }
                    RunTrialAction::Cancelled => {
                        commit_step_best(
                            step_best,
                            &mut best_config,
                            &mut best_meas,
                            &mut peak_tg,
                            &mut peak_pp,
                            &mut cp,
                        );
                        save_cp(&mut cp);
                        return Ok(TunerOutcome::Cancelled {
                            checkpoint: Box::new(cp),
                        });
                    }
                }
            }
            commit_step_best(
                step_best,
                &mut best_config,
                &mut best_meas,
                &mut peak_tg,
                &mut peak_pp,
                &mut cp,
            );
            if !budget_exhausted {
                cp.step3_batch_done = true;
                save_cp(&mut cp);
            }
        }

        if !budget_exhausted {
            progress_plan.borrow_mut().step3a_remaining = 0;
            let ub_entry_config = best_config.clone();
            let ub_entry_meas = best_meas.clone();
            let mut ub_best: Option<StepBest> = None;
            let best_b = ub_entry_config.batch_size.unwrap_or(1024);
            let mut ub_cands = batch_candidates(best_b.min(1024));
            // When ubatch is still implicit (llama.cpp default 512), probe 1024/256 before
            // re-measuring 512 so early-stopping does not spend a slot on the implicit default.
            if ub_entry_config.ubatch_size.is_none()
                && let Some(pos) = ub_cands.iter().position(|&v| v == 512)
            {
                let v = ub_cands.remove(pos);
                ub_cands.push(v);
            }
            let step3b_runnable = ub_cands
                .iter()
                .filter(|&&ub| {
                    let mut cand = ub_entry_config.clone();
                    cand.ubatch_size = Some(ub);
                    !tested_set.contains(&config_bench_signature(&cand))
                })
                .count();
            progress_plan.borrow_mut().step3b_remaining =
                u32::try_from(step3b_runnable).unwrap_or(0);
            let mut ub_non_improving = 0_u32;
            for ub in ub_cands {
                let mut cand = ub_entry_config.clone();
                cand.ubatch_size = Some(ub);
                let res = try_candidate(
                    TunerStep::UbatchSize,
                    format!("Micro-batch size: -ub {ub}"),
                    cand,
                    StepCriterion::Pp,
                    &ub_entry_meas,
                    peak_tg,
                    peak_pp,
                    &mut ub_best,
                    &workload,
                    model_n_layers,
                    runner,
                    &mut cp,
                    &mut tested_set,
                    &remaining_budget,
                    &save_cp,
                    &mut emit_progress,
                    &mut on_progress,
                );
                match res.action {
                    RunTrialAction::Continue => {
                        if res.executed {
                            if res.improved {
                                ub_non_improving = 0;
                            } else {
                                ub_non_improving += 1;
                                if ub_non_improving >= MAX_CONSECUTIVE_NON_IMPROVING {
                                    break;
                                }
                            }
                        }
                    }
                    RunTrialAction::BudgetExhausted => {
                        budget_exhausted = true;
                        break;
                    }
                    RunTrialAction::Cancelled => {
                        commit_step_best(
                            ub_best,
                            &mut best_config,
                            &mut best_meas,
                            &mut peak_tg,
                            &mut peak_pp,
                            &mut cp,
                        );
                        save_cp(&mut cp);
                        return Ok(TunerOutcome::Cancelled {
                            checkpoint: Box::new(cp),
                        });
                    }
                }
            }
            commit_step_best(
                ub_best,
                &mut best_config,
                &mut best_meas,
                &mut peak_tg,
                &mut peak_pp,
                &mut cp,
            );
        }

        if !budget_exhausted {
            cp.current_step_index = 4;
            progress_plan.borrow_mut().step3b_remaining = 0;
        }
        save_cp(&mut cp);
    }

    // Step 4: Flash Attention (On vs Off)
    if cp.current_step_index <= 4 && !budget_exhausted && supports_fa {
        let step_entry_config = best_config.clone();
        let step_entry_meas = best_meas.clone();
        let mut step_best: Option<StepBest> = None;
        let fa_candidates = match step_entry_config.flash_attn {
            Some(FlashAttnMode::On) => vec![FlashAttnMode::Off],
            Some(FlashAttnMode::Off) => vec![FlashAttnMode::On],
            Some(FlashAttnMode::Auto) | None => vec![FlashAttnMode::On, FlashAttnMode::Off],
        };
        let step4_runnable = fa_candidates
            .iter()
            .filter(|&&alt_fa| {
                let mut cand = step_entry_config.clone();
                cand.flash_attn = Some(alt_fa);
                !tested_set.contains(&config_bench_signature(&cand))
            })
            .count();
        progress_plan.borrow_mut().step4_remaining = u32::try_from(step4_runnable).unwrap_or(0);
        let fa_criterion = if input.options.goal == OptimizationGoal::LongContext {
            StepCriterion::Pp
        } else {
            StepCriterion::Tg
        };
        for alt_fa in fa_candidates {
            let mut cand = step_entry_config.clone();
            cand.flash_attn = Some(alt_fa);
            let res = try_candidate(
                TunerStep::FlashAttn,
                format!("Flash Attention: -fa {}", alt_fa.llama_flag_value()),
                cand,
                fa_criterion,
                &step_entry_meas,
                peak_tg,
                peak_pp,
                &mut step_best,
                &workload,
                model_n_layers,
                runner,
                &mut cp,
                &mut tested_set,
                &remaining_budget,
                &save_cp,
                &mut emit_progress,
                &mut on_progress,
            );
            match res.action {
                RunTrialAction::Continue => {}
                RunTrialAction::BudgetExhausted => {
                    budget_exhausted = true;
                    break;
                }
                RunTrialAction::Cancelled => {
                    commit_step_best(
                        step_best,
                        &mut best_config,
                        &mut best_meas,
                        &mut peak_tg,
                        &mut peak_pp,
                        &mut cp,
                    );
                    save_cp(&mut cp);
                    return Ok(TunerOutcome::Cancelled {
                        checkpoint: Box::new(cp),
                    });
                }
            }
        }
        commit_step_best(
            step_best,
            &mut best_config,
            &mut best_meas,
            &mut peak_tg,
            &mut peak_pp,
            &mut cp,
        );
        if !budget_exhausted {
            cp.current_step_index = 5;
            progress_plan.borrow_mut().step4_remaining = 0;
        }
        save_cp(&mut cp);
    }

    // Step 5: KV Cache (f16 by default; q8_0 only if f16 didn't fit or user allowed quality trade-off)
    if cp.current_step_index <= 5 && !budget_exhausted && kv_step_applicable {
        let step_entry_config = best_config.clone();
        let step_entry_meas = best_meas.clone();
        let mut step_best: Option<StepBest> = None;
        let current_kv = step_entry_config.cache_type_k.unwrap_or(KvCacheType::F16);
        let alt_kv = if current_kv == KvCacheType::Q8_0 {
            KvCacheType::F16
        } else {
            KvCacheType::Q8_0
        };
        let mut cand = step_entry_config;
        cand.cache_type_k = Some(alt_kv);
        cand.cache_type_v = Some(alt_kv);
        let step5_runnable = u32::from(!tested_set.contains(&config_bench_signature(&cand)));
        progress_plan.borrow_mut().step5_remaining = step5_runnable;
        let res = try_candidate(
            TunerStep::KvCache,
            format!("KV Cache: -ctk/-ctv {}", alt_kv.llama_flag_value()),
            cand,
            StepCriterion::Kv,
            &step_entry_meas,
            peak_tg,
            peak_pp,
            &mut step_best,
            &workload,
            model_n_layers,
            runner,
            &mut cp,
            &mut tested_set,
            &remaining_budget,
            &save_cp,
            &mut emit_progress,
            &mut on_progress,
        );
        commit_step_best(
            step_best,
            &mut best_config,
            &mut best_meas,
            &mut peak_tg,
            &mut peak_pp,
            &mut cp,
        );
        match res.action {
            RunTrialAction::Continue => {
                cp.current_step_index = 6;
                progress_plan.borrow_mut().step5_remaining = 0;
                save_cp(&mut cp);
            }
            RunTrialAction::BudgetExhausted => {
                budget_exhausted = true;
                save_cp(&mut cp);
            }
            RunTrialAction::Cancelled => {
                save_cp(&mut cp);
                return Ok(TunerOutcome::Cancelled {
                    checkpoint: Box::new(cp),
                });
            }
        }
    }

    // Generate the 3 profiles & final report from measured trials.
    if !budget_exhausted {
        progress_plan.borrow_mut().clear_all();
    }
    emit_progress(
        TunerStep::GeneratingProfiles,
        "Generating Fast, Long Context, and Lightweight profiles".to_owned(),
        &cp,
        None,
        None,
        &mut on_progress,
    );

    let elapsed_ms = total_elapsed_ms();
    let power_state = input.hardware.power.as_option().copied();
    let throttling_detected = cp
        .completed_trials
        .iter()
        .filter_map(|t| t.measurement.as_ref())
        .any(|m| m.throttling_detected);

    let active_budget_secs = budget_secs.get();
    let mut warnings = cp.warnings.clone();
    if budget_exhausted {
        warnings.push(format!(
            "Time budget ({active_budget_secs}s) reached; finalized using best measured configuration so far."
        ));
    }
    if throttling_detected {
        warnings.push(
            "Thermal or power throttling detected during benchmark repetitions (generation speed dropped >10% across runs)."
                .to_owned(),
        );
    }

    // D10: If llama.cpp defaults were measured and the tuned candidate does not beat defaults
    // by at least the 3% noise threshold on either generation or prompt processing, keep defaults
    // so the winning profile uses minimal flags.
    if let (Some(dc), Some(dm)) = (&defaults_cfg_measured, &defaults_meas) {
        let tg_ratio = if dm.tg_tokens_per_sec > 0.0 {
            (best_meas.tg_tokens_per_sec / dm.tg_tokens_per_sec) - 1.0
        } else {
            0.0
        };
        let pp_ratio = if dm.pp_tokens_per_sec > 0.0 {
            (best_meas.pp_tokens_per_sec / dm.pp_tokens_per_sec) - 1.0
        } else {
            0.0
        };
        let primary_regressed = match input.options.goal {
            OptimizationGoal::LongContext => pp_ratio < 0.0,
            OptimizationGoal::Fast | OptimizationGoal::Lightweight => tg_ratio < 0.0,
        };
        if (tg_ratio < NOISE_THRESHOLD_RATIO && pp_ratio < NOISE_THRESHOLD_RATIO)
            || primary_regressed
        {
            best_config = dc.clone();
            best_meas = dm.clone();
        }
    }

    let profiles = generate_three_profiles(
        input.hardware,
        input.model,
        input.supported_server_flags,
        engine_ver,
        &best_config,
        &best_meas,
        &cp.completed_trials,
    );

    let selected_profile = profiles
        .iter()
        .find(|p| p.profile.goal == input.options.goal)
        .or_else(|| profiles.first());
    let chosen_config = selected_profile
        .map(|p| p.profile.config.clone())
        .unwrap_or_else(|| best_config.clone());
    let chosen_pp_tps = selected_profile
        .and_then(|p| p.profile.bench_result.as_ref())
        .map_or(best_meas.pp_tokens_per_sec, |b| b.pp_tokens_per_sec);
    let chosen_tg_tps = selected_profile
        .and_then(|p| p.profile.bench_result.as_ref())
        .map_or(best_meas.tg_tokens_per_sec, |b| b.tg_tokens_per_sec);

    let defaults_were_already_best = defaults_cfg_measured
        .as_ref()
        .is_some_and(|dc| config_bench_signature(&best_config) == config_bench_signature(dc));
    let heuristic_was_already_best = !defaults_were_already_best
        && config_bench_signature(&best_config) == config_bench_signature(&baseline_config);

    let tg_delta_vs_defaults_percent = defaults_meas
        .as_ref()
        .map(|dm| pct_delta(chosen_tg_tps, dm.tg_tokens_per_sec));
    let pp_delta_vs_defaults_percent = defaults_meas
        .as_ref()
        .map(|dm| pct_delta(chosen_pp_tps, dm.pp_tokens_per_sec));
    let tg_delta_vs_heuristic_percent = pct_delta(chosen_tg_tps, baseline_meas.tg_tokens_per_sec);
    let pp_delta_vs_heuristic_percent = pct_delta(chosen_pp_tps, baseline_meas.pp_tokens_per_sec);
    let tg_improvement_percent =
        tg_delta_vs_defaults_percent.unwrap_or(tg_delta_vs_heuristic_percent);
    let pp_improvement_percent =
        pp_delta_vs_defaults_percent.unwrap_or(pp_delta_vs_heuristic_percent);

    let alternatives = build_estimated_alternatives(
        input.hardware,
        input.model,
        &best_config,
        &best_meas,
        &cp.completed_trials,
        &profiles,
    );

    let steps_done = u32::try_from(cp.completed_trials.len()).unwrap_or(0);
    let steps_total = if budget_exhausted {
        progress_plan
            .borrow()
            .planned_total(steps_done)
            .max(steps_done)
    } else {
        steps_done
    };

    let mut report = TunerReport {
        schema: TUNER_REPORT_SCHEMA_V2.to_owned(),
        cache_key: cache_key.clone(),
        cache_key_digest: cache_key.digest(),
        from_cache: false,
        completed: !budget_exhausted,
        budget_exhausted,
        steps_done: Some(steps_done),
        steps_total: Some(steps_total),
        saved_to_cache: false,
        selected_goal: input.options.goal,
        model_name: input
            .model
            .metadata
            .name
            .clone()
            .unwrap_or_else(|| input.model.metadata.architecture.clone()),
        quantization: input.model.metadata.quantization.display_name(),
        engine_version: engine_ver.map(str::to_owned),
        power_state,
        extended_thermal_test: workload.extended_for_throttling,
        throttling_detected,
        elapsed_ms,
        defaults_config: defaults_cfg_measured,
        defaults_pp_tps: defaults_meas.as_ref().map(|m| m.pp_tokens_per_sec),
        defaults_tg_tps: defaults_meas.as_ref().map(|m| m.tg_tokens_per_sec),
        baseline_config,
        baseline_pp_tps: baseline_meas.pp_tokens_per_sec,
        baseline_tg_tps: baseline_meas.tg_tokens_per_sec,
        chosen_config,
        chosen_pp_tps,
        chosen_tg_tps,
        tg_improvement_percent,
        pp_improvement_percent,
        tg_delta_vs_defaults_percent,
        pp_delta_vs_defaults_percent,
        tg_delta_vs_heuristic_percent,
        pp_delta_vs_heuristic_percent,
        defaults_were_already_best,
        heuristic_was_already_best,
        profiles,
        trials: cp.completed_trials.clone(),
        alternatives,
        warnings,
    };

    if let Some(cache_path) = input.cache_path.as_deref() {
        with_optional_io_lock(bench_io_lock, || -> Result<(), CoreError> {
            let (mut store, quarantine_warn) = BenchCacheStore::load_or_quarantine(cache_path);
            if let Some(warn) = quarantine_warn
                && !report.warnings.iter().any(|w| w == &warn)
            {
                report.warnings.push(warn);
            }
            let mut to_store = report.clone();
            to_store.saved_to_cache = true;
            let saved = store.upsert(cache_key, to_store);
            report.saved_to_cache = saved;
            if saved {
                match store.save_to_path(cache_path) {
                    Ok(()) => Ok(()),
                    Err(CoreError::NewerSchema {
                        file_name,
                        expected,
                        found,
                    }) => {
                        report.saved_to_cache = false;
                        let notice = format_newer_schema_notice(&file_name, &found, &expected);
                        if !report.warnings.iter().any(|w| w == &notice) {
                            report.warnings.push(notice);
                        }
                        Ok(())
                    }
                    Err(err) => Err(err),
                }
            } else {
                report.warnings.push(
                    "Kept existing complete bench cache entry instead of overwriting it with this partial result."
                        .to_owned(),
                );
                Ok(())
            }
        })?;
    }

    if !budget_exhausted {
        if let Some(cp_path) = input.checkpoint_path.as_deref() {
            with_optional_io_lock(bench_io_lock, || {
                let _ = TunerCheckpoint::remove_file(cp_path);
            });
        }
    } else {
        save_cp(&mut cp);
    }

    on_progress(TunerProgressEvent {
        phase: TunerStep::Completed,
        completed_trials: u32::try_from(report.trials.len()).unwrap_or(0),
        estimated_total_trials: u32::try_from(report.trials.len()).unwrap_or(0),
        percent: 100.0,
        elapsed_secs: elapsed_ms / 1000,
        budget_secs: active_budget_secs,
        current_candidate_label: "Optimization complete".to_owned(),
        baseline_tg: Some(report.defaults_tg_tps.unwrap_or(report.baseline_tg_tps)),
        best_tg: Some(report.chosen_tg_tps),
        best_pp: Some(report.chosen_pp_tps),
        last_trial: report.trials.last().cloned(),
        resumed_from_checkpoint,
        notice: None,
    });

    Ok(TunerOutcome::Completed(Box::new(report)))
}

/// Derives the three built-in profiles (`Fast`, `Long Context`, `Lightweight`) from real measurements.
pub fn generate_three_profiles(
    hardware: &HardwareFingerprint,
    model: &ModelInfo,
    supported_server_flags: Option<&SupportedFlags>,
    engine_version: Option<&str>,
    best_config: &EngineConfig,
    best_meas: &BenchMeasurement,
    trials: &[BenchTrial],
) -> Vec<TunedProfileEntry> {
    let power_state = hardware.power.as_option().copied();
    let now = now_unix_ms();

    let to_bench_result =
        |cfg: &EngineConfig, meas: &BenchMeasurement, is_estimated: bool| BenchResult {
            schema: BENCH_RESULT_SCHEMA_V1.to_owned(),
            config: cfg.clone(),
            pp_tokens_per_sec: meas.pp_tokens_per_sec,
            tg_tokens_per_sec: meas.tg_tokens_per_sec,
            repetitions: meas.repetitions,
            power_state,
            engine_version: engine_version.map(str::to_owned),
            is_estimated,
        };

    let best_sig = config_bench_signature(best_config);
    let find_exact_measured = |cfg: &EngineConfig| -> Option<&BenchMeasurement> {
        let target_sig = config_bench_signature(cfg);
        if target_sig == best_sig {
            return Some(best_meas);
        }
        trials.iter().rev().find_map(|t| {
            t.measurement
                .as_ref()
                .filter(|_| config_bench_signature(&t.config) == target_sig)
        })
    };

    let estimate_from_reference = |ref_cfg: &EngineConfig,
                                   ref_meas: &BenchMeasurement,
                                   target_cfg: &EngineConfig|
     -> BenchMeasurement {
        let mut est = ref_meas.clone();
        if let (Some(ref_t), Some(target_t)) = (ref_cfg.threads, target_cfg.threads)
            && target_t < ref_t
            && ref_t > 0
        {
            let scale = ((target_t as f64) / (ref_t as f64)).clamp(0.45, 1.0);
            est.tg_tokens_per_sec *= 0.85 + 0.15 * scale;
            est.pp_tokens_per_sec *= 0.65 + 0.35 * scale;
        }
        let ref_b = ref_cfg.batch_size.unwrap_or(2048).max(1) as f64;
        let target_b = target_cfg.batch_size.unwrap_or(2048).max(1) as f64;
        if target_b < ref_b {
            let b_ratio = (target_b / ref_b).clamp(0.25, 1.0);
            est.pp_tokens_per_sec *= 0.80 + 0.20 * b_ratio;
            est.tg_tokens_per_sec *= 0.98;
        }
        let ref_ub = ref_cfg.ubatch_size.unwrap_or(512).max(1) as f64;
        let target_ub = target_cfg.ubatch_size.unwrap_or(512).max(1) as f64;
        if target_ub < ref_ub {
            let ub_ratio = (target_ub / ref_ub).clamp(0.25, 1.0);
            est.pp_tokens_per_sec *= 0.90 + 0.10 * ub_ratio;
        }
        let ref_kv = ref_cfg.cache_type_k.unwrap_or(KvCacheType::F16);
        let target_kv = target_cfg.cache_type_k.unwrap_or(KvCacheType::F16);
        if target_kv != ref_kv {
            est.tg_tokens_per_sec *= 0.97;
            est.pp_tokens_per_sec *= 0.95;
        }
        est
    };

    // 1. Fast profile: recompute RAM headroom / mlock using the final measured gpu_layers & cpu_moe.
    let fast_heur = suggest_config(
        hardware,
        Some(model),
        OptimizationGoal::Fast,
        supported_server_flags,
        &best_config.host,
        best_config.port,
    );
    let mut fast_cfg = best_config.clone();
    fast_cfg.ctx_size = fast_heur.config.ctx_size;
    let fast_plan = plan_memory_with_overrides(
        hardware,
        model,
        &PlanRequest {
            target_ctx: fast_cfg.ctx_size,
            kv_cache_type: fast_cfg.cache_type_k.unwrap_or_default(),
            goal: Some(OptimizationGoal::Fast),
        },
        fast_cfg.gpu_layers,
        Some(fast_cfg.cpu_moe),
    );
    if !is_llama_defaults_config(best_config) {
        fast_cfg.no_mmap = fast_plan.recommendations.suggested_mlock;
        fast_cfg.mlock = fast_plan.recommendations.suggested_mlock;
    }
    let (fast_meas, fast_estimated) = match find_exact_measured(&fast_cfg) {
        Some(m) => (m.clone(), false),
        None => (
            estimate_from_reference(best_config, best_meas, &fast_cfg),
            true,
        ),
    };
    let fast_entry = TunedProfileEntry {
        profile: Profile {
            schema: PROFILE_SCHEMA_V1.to_owned(),
            id: BUILTIN_PROFILE_FAST_ID.to_owned(),
            name: "Fast".to_owned(),
            goal: OptimizationGoal::Fast,
            builtin: true,
            description: Some(
                "Tuned for maximum token generation throughput within safe memory limits."
                    .to_owned(),
            ),
            config: fast_cfg.clone(),
            bench_result: Some(to_bench_result(&fast_cfg, &fast_meas, fast_estimated)),
            updated_at_unix_ms: now,
        },
        recommended_priority: ProcessPriority::AboveNormal,
        estimated_only: fast_estimated,
        plan: fast_plan,
    };

    // 2. Long Context profile: depart from best_config only if a trial beats best_meas pp by >= 3%
    //    (noise threshold) while keeping >= 85% of best tg, avoiding noisy flips across runs.
    let long_heur = suggest_config(
        hardware,
        Some(model),
        OptimizationGoal::LongContext,
        supported_server_flags,
        &best_config.host,
        best_config.port,
    );
    let min_lc_pp = best_meas.pp_tokens_per_sec * (1.0 + NOISE_THRESHOLD_RATIO);
    let (lc_base_cfg, lc_base_meas) = trials
        .iter()
        .filter_map(|t| {
            t.measurement
                .as_ref()
                .filter(|m| {
                    m.tg_tokens_per_sec >= best_meas.tg_tokens_per_sec * 0.85
                        && m.pp_tokens_per_sec >= min_lc_pp
                })
                .map(|m| (&t.config, m))
        })
        .max_by(|(_, a), (_, b)| a.pp_tokens_per_sec.total_cmp(&b.pp_tokens_per_sec))
        .map_or_else(|| (best_config.clone(), best_meas), |(c, m)| (c.clone(), m));

    let mut lc_cfg = lc_base_cfg.clone();
    lc_cfg.cache_type_k = long_heur.config.cache_type_k;
    lc_cfg.cache_type_v = long_heur.config.cache_type_v;
    lc_cfg.ctx_size = long_heur.config.ctx_size;
    if let Some(ctx) = lc_cfg.ctx_size {
        if lc_cfg.batch_size.is_some_and(|b| b > ctx) {
            lc_cfg.batch_size = Some(ctx);
        }
        if lc_cfg.ubatch_size.is_some_and(|ub| ub > ctx) {
            lc_cfg.ubatch_size = Some(ctx);
        }
    }
    lc_cfg.no_mmap = false;
    lc_cfg.mlock = false;
    let (lc_meas, lc_estimated) = match find_exact_measured(&lc_cfg) {
        Some(m) => (m.clone(), false),
        None => (
            estimate_from_reference(&lc_base_cfg, lc_base_meas, &lc_cfg),
            true,
        ),
    };
    let lc_plan = plan_memory_with_overrides(
        hardware,
        model,
        &PlanRequest {
            target_ctx: lc_cfg.ctx_size,
            kv_cache_type: lc_cfg.cache_type_k.unwrap_or_default(),
            goal: Some(OptimizationGoal::LongContext),
        },
        lc_cfg.gpu_layers,
        Some(lc_cfg.cpu_moe),
    );
    let lc_entry = TunedProfileEntry {
        profile: Profile {
            schema: PROFILE_SCHEMA_V1.to_owned(),
            id: BUILTIN_PROFILE_LONG_CONTEXT_ID.to_owned(),
            name: "Long Context".to_owned(),
            goal: OptimizationGoal::LongContext,
            builtin: true,
            description: Some(
                "Maximizes context window up to 32K using tuned batch/attention settings and q8_0 KV cache."
                    .to_owned(),
            ),
            config: lc_cfg.clone(),
            bench_result: Some(to_bench_result(&lc_cfg, &lc_meas, lc_estimated)),
            updated_at_unix_ms: now,
        },
        recommended_priority: ProcessPriority::AboveNormal,
        estimated_only: lc_estimated,
        plan: lc_plan,
    };

    // 3. Lightweight profile: cap threads near half physical cores, 2K context, no mlock, Normal priority.
    let light_heur = suggest_config(
        hardware,
        Some(model),
        OptimizationGoal::Lightweight,
        supported_server_flags,
        &best_config.host,
        best_config.port,
    );
    let light_thread_cap = light_heur.config.threads.unwrap_or(2);
    let measured_light_ref = trials
        .iter()
        .filter_map(|t| {
            let t_threads = t.config.threads?;
            t.measurement
                .as_ref()
                .filter(|_| t_threads <= light_thread_cap)
                .map(|m| (&t.config, m))
        })
        .max_by(|(_, a), (_, b)| a.tg_tokens_per_sec.total_cmp(&b.tg_tokens_per_sec));

    let (light_ref_cfg, light_ref_meas) = match measured_light_ref {
        Some((cfg, meas)) => (cfg.clone(), meas),
        None => (best_config.clone(), best_meas),
    };
    let mut light_cfg = light_ref_cfg.clone();
    light_cfg.threads = Some(light_thread_cap);
    light_cfg.ctx_size = light_heur.config.ctx_size;
    let ctx_bound = light_cfg.ctx_size.unwrap_or(2048).max(1);
    let capped_b = light_cfg.batch_size.unwrap_or(512).min(512).min(ctx_bound);
    let capped_ub = light_cfg
        .ubatch_size
        .unwrap_or(256)
        .min(256)
        .min(capped_b)
        .min(ctx_bound);
    light_cfg.batch_size = Some(capped_b);
    light_cfg.ubatch_size = Some(capped_ub);
    light_cfg.cache_type_k = light_heur.config.cache_type_k;
    light_cfg.cache_type_v = light_heur.config.cache_type_v;
    light_cfg.no_mmap = false;
    light_cfg.mlock = false;
    let (light_meas, light_estimated) = match find_exact_measured(&light_cfg) {
        Some(m) => (m.clone(), false),
        None => (
            estimate_from_reference(&light_ref_cfg, light_ref_meas, &light_cfg),
            true,
        ),
    };
    let light_plan = plan_memory_with_overrides(
        hardware,
        model,
        &PlanRequest {
            target_ctx: light_cfg.ctx_size,
            kv_cache_type: light_cfg.cache_type_k.unwrap_or_default(),
            goal: Some(OptimizationGoal::Lightweight),
        },
        light_cfg.gpu_layers,
        Some(light_cfg.cpu_moe),
    );
    let light_entry = TunedProfileEntry {
        profile: Profile {
            schema: PROFILE_SCHEMA_V1.to_owned(),
            id: BUILTIN_PROFILE_LIGHTWEIGHT_ID.to_owned(),
            name: "Lightweight".to_owned(),
            goal: OptimizationGoal::Lightweight,
            builtin: true,
            description: Some(
                "Limits threads, context (2K), and memory locking for cooler, quieter multitasking."
                    .to_owned(),
            ),
            config: light_cfg.clone(),
            bench_result: Some(to_bench_result(&light_cfg, &light_meas, light_estimated)),
            updated_at_unix_ms: now,
        },
        recommended_priority: ProcessPriority::Normal,
        estimated_only: light_estimated,
        plan: light_plan,
    };

    vec![fast_entry, lc_entry, light_entry]
}

/// Builds estimated and measured alternatives for the final autotuner report (Section 6.5).
pub fn build_estimated_alternatives(
    hardware: &HardwareFingerprint,
    model: &ModelInfo,
    best_config: &EngineConfig,
    best_meas: &BenchMeasurement,
    trials: &[BenchTrial],
    profiles: &[TunedProfileEntry],
) -> Vec<EstimatedAlternative> {
    let mut alts = Vec::new();
    let cur_bpw = model
        .metadata
        .quantization
        .approx_bits_per_weight()
        .unwrap_or(4.85);

    // 1. Lower quantization projections (up to 2).
    for lower_q in model
        .metadata
        .quantization
        .next_lower_candidates()
        .into_iter()
        .take(2)
    {
        let alt_bpw = lower_q.approx_bits_per_weight().unwrap_or(cur_bpw);
        if alt_bpw <= 0.0 || alt_bpw >= cur_bpw {
            continue;
        }
        let ratio = cur_bpw / alt_bpw;
        let tg_scale = (1.0 + (ratio - 1.0) * 0.78).clamp(1.05, 2.5);
        let pp_scale = (1.0 + (ratio - 1.0) * 0.45).clamp(1.02, 1.8);
        let est_size = ((model.file_size_bytes as f64) * (alt_bpw / cur_bpw)).round() as u64;
        let est_tg = best_meas.tg_tokens_per_sec * tg_scale;
        let est_pp = best_meas.pp_tokens_per_sec * pp_scale;

        let mut scaled_model = model.clone();
        scaled_model.file_size_bytes = est_size.max(1);
        scaled_model.metadata.quantization = lower_q;
        let alt_plan = plan_memory(
            hardware,
            &scaled_model,
            &PlanRequest {
                target_ctx: best_config.ctx_size,
                kv_cache_type: best_config.cache_type_k.unwrap_or_default(),
                goal: Some(OptimizationGoal::Fast),
            },
        );

        alts.push(EstimatedAlternative {
            kind: EstimatedAlternativeKind::LowerQuantization,
            label: format!(
                "With {} quantization: ~{:.1} tok/s gen (~{:.0} tok/s prompt)",
                lower_q.display_name(),
                est_tg,
                est_pp
            ),
            quantization: Some(lower_q.display_name()),
            estimated_tg_tps: est_tg,
            estimated_pp_tps: est_pp,
            estimated_size_bytes: Some(est_size),
            max_context_tokens: Some(alt_plan.max_context_tokens),
            threads: None,
            gpu_layers: None,
            is_measured: false,
            fits: alt_plan.fits,
        });
    }

    // 2. Long context with q8_0 KV cache if Fast uses f16 and Long Context expands context.
    if let Some(lc) = profiles
        .iter()
        .find(|p| p.profile.goal == OptimizationGoal::LongContext)
        && let Some(lc_br) = &lc.profile.bench_result
        && best_config.cache_type_k.unwrap_or(KvCacheType::F16) == KvCacheType::F16
    {
        alts.push(EstimatedAlternative {
            kind: EstimatedAlternativeKind::QuantizedKvLongContext,
            label: format!(
                "Long Context (q8_0 KV, max {} ctx): {:.1} tok/s gen",
                lc.plan.max_context_tokens, lc_br.tg_tokens_per_sec
            ),
            quantization: None,
            estimated_tg_tps: lc_br.tg_tokens_per_sec,
            estimated_pp_tps: lc_br.pp_tokens_per_sec,
            estimated_size_bytes: Some(model.file_size_bytes),
            max_context_tokens: Some(lc.plan.max_context_tokens),
            threads: None,
            gpu_layers: None,
            is_measured: !lc.estimated_only,
            fits: lc.plan.fits,
        });
    }

    // 3. Lightweight cooler mode
    if let Some(light) = profiles
        .iter()
        .find(|p| p.profile.goal == OptimizationGoal::Lightweight)
        && let Some(light_br) = &light.profile.bench_result
    {
        let light_threads = light.profile.config.threads.unwrap_or(1);
        alts.push(EstimatedAlternative {
            kind: EstimatedAlternativeKind::LightweightCooler,
            label: format!(
                "Lightweight ({light_threads} threads, 2K ctx): {:.1} tok/s gen",
                light_br.tg_tokens_per_sec
            ),
            quantization: None,
            estimated_tg_tps: light_br.tg_tokens_per_sec,
            estimated_pp_tps: light_br.pp_tokens_per_sec,
            estimated_size_bytes: Some(model.file_size_bytes),
            max_context_tokens: light.profile.config.ctx_size,
            threads: Some(light_threads),
            gpu_layers: None,
            is_measured: !light.estimated_only,
            fits: light.plan.fits,
        });
    }

    // 4. CPU-only vs GPU-offload measured comparison if both were tested in Step 2.
    if best_config.gpu_layers.unwrap_or(0) > 0 {
        if let Some(cpu_trial) = trials.iter().find(|t| {
            t.step == TunerStep::GpuLayers
                && t.config.gpu_layers == Some(0)
                && t.measurement.is_some()
        }) && let Some(cpu_meas) = &cpu_trial.measurement
        {
            alts.push(EstimatedAlternative {
                kind: EstimatedAlternativeKind::CpuOnlyFallback,
                label: format!(
                    "CPU-only (-ngl 0): {:.1} tok/s gen ({:.0} tok/s prompt)",
                    cpu_meas.tg_tokens_per_sec, cpu_meas.pp_tokens_per_sec
                ),
                quantization: None,
                estimated_tg_tps: cpu_meas.tg_tokens_per_sec,
                estimated_pp_tps: cpu_meas.pp_tokens_per_sec,
                estimated_size_bytes: Some(model.file_size_bytes),
                max_context_tokens: best_config.ctx_size,
                threads: None,
                gpu_layers: Some(0),
                is_measured: true,
                fits: true,
            });
        }
    } else if let Some(gpu_trial) = trials
        .iter()
        .filter(|t| t.config.gpu_layers.unwrap_or(0) > 0 && t.measurement.is_some())
        .max_by(|a, b| {
            a.measurement
                .as_ref()
                .map_or(0.0, |m| m.tg_tokens_per_sec)
                .total_cmp(&b.measurement.as_ref().map_or(0.0, |m| m.tg_tokens_per_sec))
        })
        && let Some(gpu_meas) = &gpu_trial.measurement
    {
        let ngl = gpu_trial.config.gpu_layers.unwrap_or(0);
        alts.push(EstimatedAlternative {
            kind: EstimatedAlternativeKind::GpuOffload,
            label: format!(
                "With GPU offload (-ngl {ngl}): {:.1} tok/s gen",
                gpu_meas.tg_tokens_per_sec
            ),
            quantization: None,
            estimated_tg_tps: gpu_meas.tg_tokens_per_sec,
            estimated_pp_tps: gpu_meas.pp_tokens_per_sec,
            estimated_size_bytes: Some(model.file_size_bytes),
            max_context_tokens: best_config.ctx_size,
            threads: None,
            gpu_layers: Some(ngl),
            is_measured: true,
            fits: true,
        });
    }

    alts
}

fn pct_delta(candidate: f64, reference: f64) -> f64 {
    if reference <= 0.0 {
        0.0
    } else {
        ((candidate - reference) / reference) * 100.0
    }
}

fn config_summary(cfg: &EngineConfig) -> String {
    format!(
        "t={}, ngl={}, b={}, ub={}, fa={}, kv={}",
        cfg.threads
            .map_or_else(|| "auto".to_owned(), |v| v.to_string()),
        cfg.gpu_layers
            .map_or_else(|| "auto".to_owned(), |v| v.to_string()),
        cfg.batch_size
            .map_or_else(|| "auto".to_owned(), |v| v.to_string()),
        cfg.ubatch_size
            .map_or_else(|| "auto".to_owned(), |v| v.to_string()),
        cfg.flash_attn
            .map_or("auto", FlashAttnMode::llama_flag_value),
        cfg.cache_type_k
            .unwrap_or(KvCacheType::F16)
            .llama_flag_value(),
    )
}

fn config_bench_signature(cfg: &EngineConfig) -> String {
    let ctk = cfg.cache_type_k.unwrap_or(KvCacheType::F16);
    let ctv = cfg.cache_type_v.unwrap_or(KvCacheType::F16);
    format!(
        "t={:?}|ngl={:?}|b={:?}|ub={:?}|fa={:?}|ctk={:?}|ctv={:?}|nm={}|ml={}|nopo={}|cmoe={}|ncmoe={:?}|ot={:?}",
        cfg.threads,
        cfg.gpu_layers,
        cfg.batch_size,
        cfg.ubatch_size,
        cfg.flash_attn,
        ctk,
        ctv,
        cfg.no_mmap,
        cfg.mlock,
        cfg.no_op_offload,
        cfg.cpu_moe,
        cfg.n_cpu_moe,
        cfg.override_tensors
    )
}

fn validate_positive_speed(value: f64, label: &str) -> Result<(), CoreError> {
    if value.is_finite() && value > 0.0 {
        Ok(())
    } else {
        Err(CoreError::Validation(format!(
            "{label} must be finite and > 0.0, got {value}"
        )))
    }
}

fn validate_bench_measurement(meas: &BenchMeasurement) -> Result<(), CoreError> {
    validate_positive_speed(meas.tg_tokens_per_sec, "tg_tokens_per_sec")?;
    validate_positive_speed(meas.pp_tokens_per_sec, "pp_tokens_per_sec")?;
    Ok(())
}

/// Returns `true` when `cfg` sets no tuning overrides (pure `llama.cpp` defaults).
pub fn is_llama_defaults_config(cfg: &EngineConfig) -> bool {
    cfg.threads.is_none()
        && cfg.gpu_layers.is_none()
        && cfg.batch_size.is_none()
        && cfg.ubatch_size.is_none()
        && cfg.flash_attn.is_none()
        && cfg.cache_type_k.is_none()
        && cfg.cache_type_v.is_none()
        && !cfg.no_mmap
        && !cfg.mlock
        && !cfg.no_op_offload
        && !cfg.cpu_moe
        && cfg.n_cpu_moe.is_none()
        && cfg.override_tensors.is_empty()
}

fn validate_tuner_report(report: &TunerReport) -> Result<(), CoreError> {
    validate_schema(&report.schema, TUNER_REPORT_SCHEMA_V2)?;
    if report.cache_key_digest != report.cache_key.digest() {
        return Err(CoreError::Validation(
            "tuner report cache_key_digest does not match cache_key".to_owned(),
        ));
    }
    if let Some(cfg) = &report.defaults_config {
        cfg.validate_parameters()?;
    }
    if let Some(pp) = report.defaults_pp_tps {
        validate_positive_speed(pp, "defaults_pp_tps")?;
    }
    if let Some(tg) = report.defaults_tg_tps {
        validate_positive_speed(tg, "defaults_tg_tps")?;
    }
    report.baseline_config.validate_parameters()?;
    report.chosen_config.validate_parameters()?;
    validate_positive_speed(report.baseline_pp_tps, "baseline_pp_tps")?;
    validate_positive_speed(report.baseline_tg_tps, "baseline_tg_tps")?;
    validate_positive_speed(report.chosen_pp_tps, "chosen_pp_tps")?;
    validate_positive_speed(report.chosen_tg_tps, "chosen_tg_tps")?;
    for tuned in &report.profiles {
        tuned.profile.validate()?;
    }
    for trial in &report.trials {
        trial.config.validate_parameters()?;
        if let Some(meas) = &trial.measurement {
            validate_bench_measurement(meas)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;
    use crate::gguf::{GgufMetadata, QuantizationType};
    use crate::hardware::{CpuInfo, Detected, GpuInfo, GpuKind, GpuSource, OsInfo, RamInfo};

    const REAL_BENCH_HELP_B13091: &str = "\
usage: llama-bench.exe [options]
  -h, --help
  --version
  -r, --repetitions <n>
  -o, --output <csv|json|jsonl|md|sql>
  --no-warmup
  --offline
  -m, --model <filename>
  -p, --n-prompt <n>
  -n, --n-gen <n>
  -d, --n-depth <n>
  -b, --batch-size <n>
  -ub, --ubatch-size <n>
  -ctk, --cache-type-k <t>
  -ctv, --cache-type-v <t>
  -t, --threads <n>
  -ngl, --n-gpu-layers <n>
  -ncmoe, --n-cpu-moe <n>
  -fa, --flash-attn <on|off|auto>
  -lm, --load-mode <auto|none|mmap|mlock|mmap+mlock|dio>
  -ot --override-tensor <expr>
";

    fn sample_hw(power: PowerState, dedicated_vram_gib: Option<u64>) -> HardwareFingerprint {
        let mut gpus = Vec::new();
        if let Some(vram) = dedicated_vram_gib {
            gpus.push(GpuInfo {
                name: "NVIDIA GeForce RTX 4070".to_owned(),
                vendor: Some("NVIDIA".to_owned()),
                kind: GpuKind::Dedicated,
                vram_total_bytes: Detected::known(vram * 1024 * 1024 * 1024),
                vram_free_bytes: Detected::known(vram * 1024 * 1024 * 1024),
                shared_memory_bytes: Detected::known(8 * 1024 * 1024 * 1024),
                backend: Detected::known("cuda".to_owned()),
                engine_device_id: Some("CUDA0".to_owned()),
                source: GpuSource::Merged,
            });
        }
        HardwareFingerprint {
            schema: crate::hardware::HARDWARE_SCHEMA_V1.to_owned(),
            cpu: CpuInfo {
                model: Detected::known("AMD Ryzen 5 7530U".to_owned()),
                arch: "x86_64".to_owned(),
                physical_cores: Detected::known(6),
                logical_cores: Detected::known(12),
                instruction_sets: vec!["avx2".to_owned()],
            },
            ram: RamInfo {
                total_bytes: Detected::known(32 * 1024 * 1024 * 1024),
                available_bytes: Detected::known(20 * 1024 * 1024 * 1024),
                speed_mts: Detected::known(3200),
                channels: Detected::known(2),
                memory_type: Detected::known("DDR4".to_owned()),
                module_count: Detected::known(2),
            },
            gpus,
            gpu_detection_note: None,
            gpu_detection_note_code: None,
            os: OsInfo {
                family: "windows".to_owned(),
                name: Detected::known("Windows 11".to_owned()),
                version: Detected::known("26300".to_owned()),
            },
            power: Detected::known(power),
        }
    }

    fn sample_model() -> ModelInfo {
        ModelInfo {
            schema: crate::gguf::MODEL_SCHEMA_V1.to_owned(),
            path: "C:\\models\\llama-3.2-3b-q4_k_m.gguf".to_owned(),
            file_size_bytes: 2 * 1024 * 1024 * 1024,
            fast_hash: "deadbeef1234".to_owned(),
            metadata: GgufMetadata {
                version: 3,
                tensor_count: 255,
                metadata_kv_count: 20,
                architecture: "llama".to_owned(),
                name: Some("Llama-3.2-3B".to_owned()),
                size_label: Some("3B".to_owned()),
                general_type: Some("model".to_owned()),
                file_type: Some(15),
                quantization: QuantizationType::Q4KM,
                quantization_version: Some(2),
                n_layer: 28,
                n_embd: 3072,
                n_head: 24,
                n_head_kv: 8,
                key_length: Some(128),
                value_length: Some(128),
                context_length: 131072,
                sliding_window: None,
                expert_count: None,
                expert_used_count: None,
                split_count: None,
                split_no: None,
            },
            split_files_found: None,
            split_files_missing: None,
        }
    }

    struct MockBenchRunner {
        caps: BenchCapabilities,
        cancelled: AtomicBool,
        calls: RefCell<Vec<BenchRunParams>>,
        oom_above_ngl: Option<u32>,
        cancel_after_calls: Option<usize>,
        heuristic_best: bool,
        throttling: bool,
    }

    impl MockBenchRunner {
        fn new(caps: BenchCapabilities) -> Self {
            Self {
                caps,
                cancelled: AtomicBool::new(false),
                calls: RefCell::new(Vec::new()),
                oom_above_ngl: None,
                cancel_after_calls: None,
                heuristic_best: false,
                throttling: false,
            }
        }
    }

    impl BenchRunner for MockBenchRunner {
        fn capabilities(&self) -> &BenchCapabilities {
            &self.caps
        }

        fn run_bench(
            &self,
            params: &BenchRunParams,
            _remaining_budget: Duration,
        ) -> Result<BenchMeasurement, BenchFailureKind> {
            let call_num = {
                let mut guard = self.calls.borrow_mut();
                guard.push(params.clone());
                guard.len()
            };

            if let Some(limit) = self.cancel_after_calls
                && call_num > limit
            {
                self.cancelled.store(true, Ordering::SeqCst);
                return Err(BenchFailureKind::Cancelled);
            }

            if let Some(oom_ngl) = self.oom_above_ngl
                && params.gpu_layers.unwrap_or(0) >= oom_ngl
            {
                return Err(BenchFailureKind::OutOfMemory {
                    detail: "vk::OutOfDeviceMemoryError".to_owned(),
                });
            }

            let threads = params.threads.unwrap_or(6);
            let ngl = params.gpu_layers.unwrap_or(0);
            let batch = params.batch_size.unwrap_or(512);
            let ubatch = params.ubatch_size.unwrap_or(256);
            let fa_on = params.flash_attn == Some(FlashAttnMode::On);
            let q8_kv = params.cache_type_k == Some(KvCacheType::Q8_0);

            let (tg, pp) = if self.heuristic_best {
                let t_score = if threads == 6 { 30.0 } else { 28.0 };
                let ngl_score = if ngl >= 28 { 10.0 } else { 2.0 };
                let pp_score = if batch == 2048 && ubatch == 512 {
                    180.0
                } else {
                    160.0
                };
                (
                    t_score + ngl_score + if fa_on { 2.0 } else { 0.0 },
                    pp_score,
                )
            } else {
                // Make -t 5 (step from 3..12) or -t 4 faster than baseline -t 6, -b 512 faster than 2048, -fa off faster, etc.
                let t_bonus = match threads {
                    3 => 36.0,
                    5 => 38.0,
                    7 => 34.0,
                    _ => 30.0,
                };
                let ngl_bonus = if ngl >= 28 {
                    16.0
                } else if ngl >= 14 {
                    12.0
                } else {
                    0.0
                };
                let kv_bonus = if q8_kv { 3.5 } else { 0.0 };
                let fa_bonus = if fa_on { 0.0 } else { 3.0 };
                let pp_base = match (batch, ubatch) {
                    (512, 256) => 240.0,
                    (512, _) => 210.0,
                    (1024, _) => 195.0,
                    _ => 170.0,
                };
                (
                    t_bonus + ngl_bonus + kv_bonus + fa_bonus,
                    pp_base + (ngl as f64) * 2.0,
                )
            };

            let tg_samples = if self.throttling {
                vec![tg * 1.15, tg, tg * 0.85]
            } else {
                vec![tg * 0.99, tg, tg * 1.01]
            };

            Ok(BenchMeasurement {
                pp_tokens_per_sec: pp,
                tg_tokens_per_sec: tg,
                pp_samples: vec![pp * 0.99, pp, pp * 1.01],
                tg_samples,
                repetitions: params.repetitions,
                n_prompt: params.n_prompt,
                n_gen: params.n_gen,
                warmup_discarded: true,
                elapsed_ms: 25,
                throttling_detected: self.throttling,
                build_number: Some(13091),
                build_commit: Some("7c02357ab".to_owned()),
                backends: Some("Vulkan".to_owned()),
            })
        }

        fn is_cancelled(&self) -> bool {
            self.cancelled.load(Ordering::SeqCst)
        }
    }

    #[test]
    fn computes_exact_median_and_parses_llama_bench_json() {
        assert_eq!(compute_median(&[10.0, 30.0, 20.0]), Some(20.0));
        assert_eq!(compute_median(&[10.0, 20.0, 30.0, 40.0]), Some(25.0));
        assert_eq!(compute_median(&[]), None);

        let raw_json = r#"
[
  {
    "build_commit": "7c02357ab",
    "build_number": 13091,
    "backends": "Vulkan",
    "n_prompt": 512,
    "n_gen": 0,
    "avg_ts": 152.5,
    "samples_ts": [150.0, 160.0, 151.0]
  },
  {
    "build_commit": "7c02357ab",
    "build_number": 13091,
    "backends": "Vulkan",
    "n_prompt": 0,
    "n_gen": 128,
    "avg_ts": 25.0,
    "samples_ts": [28.0, 25.0, 23.0]
  }
]
"#;
        let parsed = parse_llama_bench_json(raw_json).expect("parse json");
        assert_eq!(parsed.pp_tokens_per_sec, 151.0);
        assert_eq!(parsed.tg_tokens_per_sec, 25.0);
        assert_eq!(parsed.repetitions, 3);
        assert!(parsed.throttling_detected);
        assert_eq!(parsed.build_number, Some(13091));
    }

    #[test]
    fn detects_oom_and_builds_bench_args_from_b13091_help() {
        assert!(is_oom_output("ggml_vulkan: vk::OutOfDeviceMemoryError", ""));
        assert!(is_oom_output("", "CUDA error: out of memory"));
        assert!(!is_oom_output("model loaded successfully", ""));

        let caps = BenchCapabilities::from_help(
            REAL_BENCH_HELP_B13091,
            Some("13091".to_owned()),
            vec!["vulkan".to_owned()],
        );
        assert!(caps.has_no_warmup);
        assert!(caps.has_offline);
        assert!(caps.has_load_mode);
        assert!(!caps.flash_attn_numeric);

        let params = BenchRunParams {
            model_path: "model.gguf".to_owned(),
            threads: Some(6),
            gpu_layers: Some(28),
            batch_size: Some(512),
            ubatch_size: Some(256),
            flash_attn: Some(FlashAttnMode::On),
            cache_type_k: Some(KvCacheType::Q8_0),
            cache_type_v: Some(KvCacheType::Q8_0),
            no_mmap: true,
            mlock: true,
            no_op_offload: false,
            cpu_moe: false,
            n_cpu_moe: None,
            fallback_cpu_moe_layers: None,
            override_tensors: Vec::new(),
            n_prompt: 512,
            n_gen: 128,
            repetitions: 3,
            n_depth: 0,
        };
        let args = build_llama_bench_args(&params, Some(&caps), false);
        assert!(args.contains(&"--offline".to_owned()));
        assert!(!args.contains(&"--no-warmup".to_owned()));
        assert!(args.windows(2).any(|w| w == ["-lm", "mlock"]));
        assert!(args.windows(2).any(|w| w == ["-fa", "on"]));
        assert!(args.windows(2).any(|w| w == ["-ctk", "q8_0"]));
    }

    #[test]
    fn thread_and_gpu_candidates_respect_section_6_5_rules() {
        let hw = sample_hw(PowerState::Ac, Some(8));
        let threads = thread_candidates(&hw);
        // 6 physical, 12 logical -> focused <= 3 candidates: half phys (3), heuristic (6), logical (12)
        assert!(threads.len() <= 3);
        assert_eq!(threads, vec![3, 6, 12]);

        let model = sample_model();
        let plan = plan_memory(&hw, &model, &PlanRequest::default());
        let gpus = gpu_layers_candidates(&hw, &model, &plan, &["cuda".to_owned()]);
        // n_layer = 28 -> full offload recommends -ngl 29 (blocks + output layer) first.
        assert_eq!(gpus, vec![29, 14, 0]);

        let cpu_only = gpu_layers_candidates(&hw, &model, &plan, &["cpu".to_owned()]);
        assert!(cpu_only.is_empty() || !hw.gpus.is_empty());
    }

    #[test]
    fn autotuner_improves_config_caches_and_generates_three_profiles() {
        let dir = std::env::temp_dir().join(format!("speedia_tuner_core_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create dir");
        let cache_path = dir.join("bench_cache.json");
        let cp_path = dir.join("tuner_checkpoint.json");

        let hw = sample_hw(PowerState::Ac, Some(8));
        let model = sample_model();
        let caps = BenchCapabilities::from_help(
            REAL_BENCH_HELP_B13091,
            Some("b13091".to_owned()),
            vec!["cuda".to_owned()],
        );
        let runner = MockBenchRunner::new(caps);
        let mut progress_count = 0_u32;

        let input = TunerInput {
            hardware: &hw,
            model: &model,
            supported_server_flags: None,
            engine_version: Some("b13091"),
            binary_path: Path::new("llama-bench.exe"),
            options: TunerOptions::default(),
            cache_path: Some(cache_path.clone()),
            checkpoint_path: Some(cp_path.clone()),
        };

        let outcome = run_autotune(&input, &runner, |_| progress_count += 1).expect("run autotune");
        let report = match outcome {
            TunerOutcome::Completed(r) => r,
            TunerOutcome::Cancelled { .. } => panic!("expected completion"),
        };

        assert!(!report.from_cache);
        assert!(!report.heuristic_was_already_best);
        assert!(report.chosen_tg_tps > report.baseline_tg_tps);
        assert!(report.tg_improvement_percent >= 3.0);
        assert_eq!(report.profiles.len(), 3);
        assert!(!report.alternatives.is_empty());
        assert!(cache_path.is_file());
        assert!(!cp_path.exists());
        assert!(progress_count > 0);
        // KV f16 fits comfortably and allow_kv_quality_loss is false -> KvCache step skipped.
        assert!(!report.trials.iter().any(|t| t.step == TunerStep::KvCache));

        // Second run hits cache without invoking MockBenchRunner.
        let calls_before = runner.calls.borrow().len();
        let cached_outcome = run_autotune(&input, &runner, |_| {}).expect("cached run");
        let cached_report = match cached_outcome {
            TunerOutcome::Completed(r) => r,
            TunerOutcome::Cancelled { .. } => panic!("expected cached completion"),
        };
        assert!(cached_report.from_cache);
        assert_eq!(runner.calls.borrow().len(), calls_before);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn autotuner_handles_oom_backoff_cancel_resume_and_battery_throttling() {
        let dir = std::env::temp_dir().join(format!("speedia_tuner_resume_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create dir");
        let cache_path = dir.join("bench_cache.json");
        let cp_path = dir.join("tuner_checkpoint.json");

        let hw = sample_hw(PowerState::Battery, Some(8));
        let model = sample_model();
        let caps = BenchCapabilities::from_help(
            REAL_BENCH_HELP_B13091,
            Some("b13091".to_owned()),
            vec!["cuda".to_owned()],
        );

        let mut runner1 = MockBenchRunner::new(caps.clone());
        runner1.oom_above_ngl = Some(28);
        runner1.cancel_after_calls = Some(4);

        let input1 = TunerInput {
            hardware: &hw,
            model: &model,
            supported_server_flags: None,
            engine_version: Some("b13091"),
            binary_path: Path::new("llama-bench.exe"),
            options: TunerOptions {
                allow_kv_quality_loss: true,
                ..TunerOptions::default()
            },
            cache_path: Some(cache_path.clone()),
            checkpoint_path: Some(cp_path.clone()),
        };

        let cancelled = run_autotune(&input1, &runner1, |_| {}).expect("cancel mid-run");
        assert!(matches!(cancelled, TunerOutcome::Cancelled { .. }));
        assert!(cp_path.is_file());

        // Resume with no cancellation and throttling enabled.
        let mut runner2 = MockBenchRunner::new(caps);
        runner2.oom_above_ngl = Some(28);
        runner2.throttling = true;

        let input2 = TunerInput {
            options: TunerOptions {
                resume: true,
                allow_kv_quality_loss: true,
                ..TunerOptions::default()
            },
            ..input1
        };

        let resumed = run_autotune(&input2, &runner2, |_| {}).expect("resume autotune");
        let report = match resumed {
            TunerOutcome::Completed(r) => r,
            TunerOutcome::Cancelled { .. } => panic!("expected completion after resume"),
        };

        assert!(report.extended_thermal_test);
        assert!(report.throttling_detected);
        assert_eq!(report.power_state, Some(PowerState::Battery));
        assert!(report.trials.iter().any(|t| t.step == TunerStep::KvCache));
        assert!(
            report
                .trials
                .iter()
                .any(|t| t.outcome == TrialOutcome::OutOfMemory)
        );
        assert!(!cp_path.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn autotuner_confirms_when_heuristic_is_already_best() {
        let hw = sample_hw(PowerState::Ac, Some(8));
        let model = sample_model();
        let caps = BenchCapabilities::from_help(
            REAL_BENCH_HELP_B13091,
            Some("b13091".to_owned()),
            vec!["cuda".to_owned()],
        );
        let mut runner = MockBenchRunner::new(caps);
        runner.heuristic_best = true;

        let input = TunerInput {
            hardware: &hw,
            model: &model,
            supported_server_flags: None,
            engine_version: Some("b13091"),
            binary_path: Path::new("llama-bench.exe"),
            options: TunerOptions::default(),
            cache_path: None,
            checkpoint_path: None,
        };
        let outcome = run_autotune(&input, &runner, |_| {}).expect("heuristic best");
        let TunerOutcome::Completed(report) = outcome else {
            panic!("expected completion");
        };
        assert!(report.heuristic_was_already_best);
        assert!(!report.defaults_were_already_best);
        assert_eq!(report.tg_delta_vs_heuristic_percent, 0.0);
        assert!(report.tg_delta_vs_defaults_percent.is_some_and(|d| d > 3.0));
        assert_eq!(
            report.tg_improvement_percent,
            report.tg_delta_vs_defaults_percent.unwrap()
        );
    }

    #[test]
    fn bench_cache_and_checkpoint_validate_configs_speeds_and_size_bounds() {
        let hw = sample_hw(PowerState::Ac, Some(8));
        let model = sample_model();
        let key = BenchCacheKey::build(&model, Some("b13091"), &hw, false);

        // Invalid EngineConfig (host 0.0.0.0) inside BenchCacheStore must fail validate().
        let mut bad_cfg = EngineConfig::new("m.gguf");
        bad_cfg.host = "0.0.0.0".to_owned();
        let bad_report = TunerReport {
            schema: TUNER_REPORT_SCHEMA_V2.to_owned(),
            cache_key: key.clone(),
            cache_key_digest: key.digest(),
            from_cache: false,
            completed: true,
            budget_exhausted: false,
            steps_done: None,
            steps_total: None,
            saved_to_cache: false,
            selected_goal: OptimizationGoal::Fast,
            model_name: "Demo".to_owned(),
            quantization: "Q4_K_M".to_owned(),
            engine_version: Some("b13091".to_owned()),
            power_state: Some(PowerState::Ac),
            extended_thermal_test: false,
            throttling_detected: false,
            elapsed_ms: 100,
            defaults_config: None,
            defaults_pp_tps: None,
            defaults_tg_tps: None,
            baseline_config: bad_cfg.clone(),
            baseline_pp_tps: 100.0,
            baseline_tg_tps: 30.0,
            chosen_config: bad_cfg.clone(),
            chosen_pp_tps: 100.0,
            chosen_tg_tps: 30.0,
            tg_improvement_percent: 0.0,
            pp_improvement_percent: 0.0,
            tg_delta_vs_defaults_percent: None,
            pp_delta_vs_defaults_percent: None,
            tg_delta_vs_heuristic_percent: 0.0,
            pp_delta_vs_heuristic_percent: 0.0,
            defaults_were_already_best: false,
            heuristic_was_already_best: true,
            profiles: Vec::new(),
            trials: Vec::new(),
            alternatives: Vec::new(),
            warnings: Vec::new(),
        };
        let mut cache = BenchCacheStore::new();
        cache.upsert(key.clone(), bad_report);
        assert!(
            cache.validate().is_err(),
            "BenchCacheStore with invalid host config must fail validation"
        );

        // Checkpoint with invalid baseline_config or non-positive speed must fail validate().
        let bad_cp = TunerCheckpoint {
            schema: TUNER_CHECKPOINT_SCHEMA_V2.to_owned(),
            cache_key: key,
            model_path: "m.gguf".to_owned(),
            binary_path: "llama-bench".to_owned(),
            options: TunerOptions::default(),
            created_at_unix_ms: 1,
            updated_at_unix_ms: 2,
            elapsed_ms: 10,
            defaults_attempted: true,
            defaults_config: None,
            defaults_measurement: None,
            baseline_config: Some(bad_cfg.clone()),
            baseline_measurement: Some(BenchMeasurement {
                pp_tokens_per_sec: 100.0,
                tg_tokens_per_sec: -5.0,
                pp_samples: vec![100.0],
                tg_samples: vec![-5.0],
                repetitions: 1,
                n_prompt: 512,
                n_gen: 128,
                warmup_discarded: true,
                elapsed_ms: 10,
                throttling_detected: false,
                build_number: None,
                build_commit: None,
                backends: None,
            }),
            current_best_config: Some(bad_cfg),
            current_best_measurement: None,
            current_step_index: 0,
            completed_trials: Vec::new(),
            tested_signatures: Vec::new(),
            oom_ngl_ceiling: None,
            last_ok_ngl: None,
            step3_batch_done: false,
            warnings: Vec::new(),
        };
        assert!(
            bad_cp.validate().is_err(),
            "TunerCheckpoint with invalid config/speed must fail validation"
        );
    }

    #[test]
    fn oom_detection_avoids_benign_memory_allocation_logs_and_trials_have_per_trial_cap() {
        assert!(
            !is_oom_output(
                "ggml_vulkan: memory allocation aligned to 256 bytes",
                "[{\"avg_ts\": 50.0}]"
            ),
            "benign informational log containing 'memory allocation' must not trigger OOM"
        );
        assert!(is_oom_output("error: memory allocation failed", ""));

        // Verify per-trial timeout cap (<= 120s) even when total budget is 600s,
        // and that a single candidate timeout does not abort the whole session.
        struct CapCheckRunner {
            caps: BenchCapabilities,
            max_seen_budget: std::sync::Mutex<Duration>,
            timed_out_once: std::sync::atomic::AtomicBool,
        }
        impl BenchRunner for CapCheckRunner {
            fn capabilities(&self) -> &BenchCapabilities {
                &self.caps
            }
            fn run_bench(
                &self,
                params: &BenchRunParams,
                remaining_budget: Duration,
            ) -> Result<BenchMeasurement, BenchFailureKind> {
                let mut guard = self.max_seen_budget.lock().unwrap();
                if remaining_budget > *guard {
                    *guard = remaining_budget;
                }
                drop(guard);

                // Timeout on the first non-baseline candidate only.
                if params.threads == Some(2)
                    && !self
                        .timed_out_once
                        .swap(true, std::sync::atomic::Ordering::SeqCst)
                {
                    return Err(BenchFailureKind::Timeout);
                }
                Ok(BenchMeasurement {
                    pp_tokens_per_sec: 150.0,
                    tg_tokens_per_sec: 40.0,
                    pp_samples: vec![150.0],
                    tg_samples: vec![40.0],
                    repetitions: 1,
                    n_prompt: 128,
                    n_gen: 64,
                    warmup_discarded: true,
                    elapsed_ms: 5,
                    throttling_detected: false,
                    build_number: None,
                    build_commit: None,
                    backends: None,
                })
            }
            fn is_cancelled(&self) -> bool {
                false
            }
        }

        let hw = sample_hw(PowerState::Ac, None);
        let model = sample_model();
        let runner = CapCheckRunner {
            caps: BenchCapabilities::default(),
            max_seen_budget: std::sync::Mutex::new(Duration::ZERO),
            timed_out_once: std::sync::atomic::AtomicBool::new(false),
        };
        let input = TunerInput {
            hardware: &hw,
            model: &model,
            supported_server_flags: None,
            engine_version: Some("b13091"),
            binary_path: Path::new("llama-bench.exe"),
            options: TunerOptions {
                time_budget_secs: 600,
                ..TunerOptions::default()
            },
            cache_path: None,
            checkpoint_path: None,
        };

        let outcome = run_autotune(&input, &runner, |_| {}).expect("autotune completes");
        let max_seen = *runner.max_seen_budget.lock().unwrap();
        assert!(
            max_seen <= Duration::from_secs(120),
            "per-trial budget must be capped at 120s, saw {max_seen:?}"
        );
        match outcome {
            TunerOutcome::Completed(report) => {
                assert!(
                    !report.budget_exhausted,
                    "single candidate timeout should not exhaust total 600s budget"
                );
            }
            TunerOutcome::Cancelled { .. } => panic!("unexpected cancel"),
        }
    }

    #[test]
    fn gpu_layers_oom_backoff_midpoint_does_not_overflow() {
        let mut hw = sample_hw(PowerState::Ac, None);
        hw.gpus.push(GpuInfo {
            name: "Integrated GPU".to_owned(),
            vendor: Some("AMD".to_owned()),
            kind: GpuKind::Integrated,
            vram_total_bytes: Detected::known(2 * 1024 * 1024 * 1024),
            vram_free_bytes: Detected::unknown("shared"),
            shared_memory_bytes: Detected::known(16 * 1024 * 1024 * 1024),
            backend: Detected::known("vulkan".to_owned()),
            engine_device_id: Some("Vulkan0".to_owned()),
            source: GpuSource::Merged,
        });
        let mut model = sample_model();
        // Force huge n_layer (> u32::MAX / 2) on an iGPU where suggested_gpu_layers is None
        // so last_ok_ngl + ngl would overflow u32 during OOM backoff.
        model.metadata.n_layer = 3_000_000_000;
        model.metadata.n_head_kv = 1;
        model.metadata.key_length = Some(1);
        model.metadata.value_length = Some(1);
        model.metadata.context_length = 1;
        model.file_size_bytes = 64 * 1024 * 1024;

        let runner = MockBenchRunner {
            caps: BenchCapabilities {
                version: Some("b13091".to_owned()),
                backends: vec!["vulkan".to_owned()],
                has_no_warmup: true,
                ..BenchCapabilities::default()
            },
            cancelled: AtomicBool::new(false),
            calls: RefCell::new(Vec::new()),
            oom_above_ngl: Some(2_000_000_000),
            cancel_after_calls: None,
            heuristic_best: false,
            throttling: false,
        };
        let input = TunerInput {
            hardware: &hw,
            model: &model,
            supported_server_flags: None,
            engine_version: Some("b13091"),
            binary_path: Path::new("llama-bench.exe"),
            options: TunerOptions::default(),
            cache_path: None,
            checkpoint_path: None,
        };

        let outcome = run_autotune(&input, &runner, |_| {}).expect("autotune must not panic");
        assert!(matches!(outcome, TunerOutcome::Completed(_)));
    }

    #[test]
    fn parses_llama_bench_jsonl_bracketed_logs_and_extreme_median() {
        let jsonl = "\
[Vulkan] device 0 selected\n\
{\"build_number\":13091,\"n_prompt\":512,\"n_gen\":0,\"avg_ts\":210.0,\"samples_ts\":[208.0,210.0,212.0]}\n\
{\"build_number\":13091,\"n_prompt\":0,\"n_gen\":128,\"avg_ts\":55.0,\"samples_ts\":[54.0,55.0,56.0]}\n";
        let m_jsonl = parse_llama_bench_json(jsonl).expect("JSONL with samples_ts must parse");
        assert!((m_jsonl.pp_tokens_per_sec - 210.0).abs() < 1e-6);
        assert!((m_jsonl.tg_tokens_per_sec - 55.0).abs() < 1e-6);

        let bracketed_json = "\
[Vulkan] init device 0\n\
[\n\
  {\"n_prompt\":512,\"n_gen\":0,\"avg_ts\":300.0,\"samples_ts\":[299.0,301.0]},\n\
  {\"n_prompt\":0,\"n_gen\":128,\"avg_ts\":62.0,\"samples_ts\":[61.0,63.0]}\n\
]\n\
[Vulkan] cleanup complete\n";
        let m_json = parse_llama_bench_json(bracketed_json)
            .expect("JSON array surrounded by bracketed logs must parse");
        assert!((m_json.pp_tokens_per_sec - 300.0).abs() < 1e-6);
        assert!((m_json.tg_tokens_per_sec - 62.0).abs() < 1e-6);

        let extreme = compute_median(&[f64::MAX, f64::MAX]).expect("median of f64::MAX");
        assert!(
            extreme.is_finite(),
            "compute_median must not overflow to infinity, got {extreme}"
        );

        let mut cfg_a = EngineConfig::new("m.gguf");
        let mut cfg_b = EngineConfig::new("m.gguf");
        cfg_b.cpu_moe = true;
        assert_ne!(
            config_bench_signature(&cfg_a),
            config_bench_signature(&cfg_b),
            "config_bench_signature must distinguish cpu_moe"
        );
        cfg_a.override_tensors = vec![".ffn_up=CPU".to_owned()];
        assert_ne!(
            config_bench_signature(&cfg_a),
            config_bench_signature(&EngineConfig::new("m.gguf")),
            "config_bench_signature must distinguish override_tensors"
        );

        // Verify cpu_moe translates to -ncmoe <n_layer> on b13091 (lacks --cpu-moe)
        // and --cpu-moe on builds that advertise it.
        let caps_b13091 = BenchCapabilities::from_help(
            REAL_BENCH_HELP_B13091,
            Some("13091".to_owned()),
            vec!["vulkan".to_owned()],
        );
        let workload = BenchWorkload {
            n_prompt: 512,
            n_gen: 128,
            repetitions: 3,
            extended_for_throttling: false,
        };
        let params_moe = BenchRunParams::from_config_with_layers(&cfg_b, &workload, Some(32));
        assert!(params_moe.cpu_moe);
        let args_b13091 = build_llama_bench_args(&params_moe, Some(&caps_b13091), false);
        assert!(
            args_b13091.windows(2).any(|w| w == ["-ncmoe", "32"]),
            "b13091 llama-bench should fall back to -ncmoe 32 for cpu_moe, got {args_b13091:?}"
        );

        let caps_with_cmoe = BenchCapabilities::from_help(
            "-m, --model FNAME\n-cmoe, --cpu-moe\n-ncmoe, --n-cpu-moe N\n",
            Some("14000".to_owned()),
            vec!["cuda".to_owned()],
        );
        let args_cmoe = build_llama_bench_args(&params_moe, Some(&caps_with_cmoe), false);
        assert!(
            args_cmoe.contains(&"--cpu-moe".to_owned()),
            "should emit --cpu-moe when advertised, got {args_cmoe:?}"
        );

        // Verify run_autotune passes cpu_moe=true into BenchRunParams for MoE models on 8 GiB GPU
        // when system RAM fits the CPU-offloaded expert weights.
        let mut hw = sample_hw(PowerState::Ac, Some(8));
        hw.ram.total_bytes = Detected::known(64 * 1024 * 1024 * 1024);
        hw.ram.available_bytes = Detected::known(48 * 1024 * 1024 * 1024);
        let mut moe_model = sample_model();
        moe_model.file_size_bytes = 26 * 1024 * 1024 * 1024;
        moe_model.metadata.n_layer = 32;
        moe_model.metadata.expert_count = Some(8);
        moe_model.metadata.expert_used_count = Some(2);
        let runner = MockBenchRunner {
            caps: caps_b13091,
            cancelled: AtomicBool::new(false),
            calls: RefCell::new(Vec::new()),
            oom_above_ngl: None,
            cancel_after_calls: None,
            heuristic_best: true,
            throttling: false,
        };
        let input = TunerInput {
            hardware: &hw,
            model: &moe_model,
            supported_server_flags: None,
            engine_version: Some("13091"),
            binary_path: Path::new("llama-bench.exe"),
            options: TunerOptions::default(),
            cache_path: None,
            checkpoint_path: None,
        };
        let _ = run_autotune(&input, &runner, |_| {}).expect("MoE autotune");
        let calls = runner.calls.borrow();
        assert!(calls.len() >= 2);
        // First call is pure llama.cpp defaults (D10: no tuning flags); all subsequent MoE trials
        // preserve cpu_moe=true and fallback_cpu_moe_layers=Some(32).
        assert!(!calls[0].cpu_moe);
        assert!(
            calls[1..]
                .iter()
                .all(|c| c.cpu_moe && c.fallback_cpu_moe_layers == Some(32)),
            "all non-defaults MoE trials should preserve cpu_moe=true and fallback_cpu_moe_layers=Some(32)"
        );
    }

    #[test]
    fn step_search_avoids_order_bias_ubatch_contamination_drift_and_misclassified_noise() {
        struct StepOrderRunner {
            caps: BenchCapabilities,
            calls: RefCell<Vec<BenchRunParams>>,
        }

        impl BenchRunner for StepOrderRunner {
            fn capabilities(&self) -> &BenchCapabilities {
                &self.caps
            }

            fn run_bench(
                &self,
                params: &BenchRunParams,
                _remaining_budget: Duration,
            ) -> Result<BenchMeasurement, BenchFailureKind> {
                self.calls.borrow_mut().push(params.clone());
                let t = params.threads.unwrap_or(6);
                let b = params.batch_size.unwrap_or(2048);
                let ub = params.ubatch_size.unwrap_or(512);
                let fa = params.flash_attn.unwrap_or(FlashAttnMode::On);

                let (mut tg, mut pp) = match t {
                    3 => (103.5, 200.0),
                    12 => (106.4, 200.0),
                    _ => (100.0, 200.0),
                };

                if b == 128 {
                    pp = 210.0;
                    tg *= 0.98;
                } else if b == 512 && ub == 512 {
                    pp = 230.0;
                    tg *= 0.98;
                } else if b == 512 && ub == 128 {
                    pp = 190.0;
                }

                if b == 512 && ub == 256 {
                    pp = 260.0;
                    tg *= 0.96;
                }

                if fa == FlashAttnMode::Off {
                    tg *= 0.50;
                    pp *= 1.001;
                }

                Ok(BenchMeasurement {
                    pp_tokens_per_sec: pp,
                    tg_tokens_per_sec: tg,
                    pp_samples: vec![pp, pp, pp],
                    tg_samples: vec![tg, tg, tg],
                    repetitions: 3,
                    n_prompt: params.n_prompt,
                    n_gen: params.n_gen,
                    warmup_discarded: true,
                    elapsed_ms: 10,
                    throttling_detected: false,
                    build_number: Some(13091),
                    build_commit: None,
                    backends: Some("CPU".to_owned()),
                })
            }

            fn is_cancelled(&self) -> bool {
                false
            }
        }

        let hw = sample_hw(PowerState::Ac, None);
        let model = sample_model();
        let caps = BenchCapabilities::from_help(
            REAL_BENCH_HELP_B13091,
            Some("b13091".to_owned()),
            vec!["cpu".to_owned()],
        );
        let runner = StepOrderRunner {
            caps,
            calls: RefCell::new(Vec::new()),
        };
        let input = TunerInput {
            hardware: &hw,
            model: &model,
            supported_server_flags: None,
            engine_version: Some("b13091"),
            binary_path: Path::new("llama-bench.exe"),
            options: TunerOptions::default(),
            cache_path: None,
            checkpoint_path: None,
        };
        let TunerOutcome::Completed(report) = run_autotune(&input, &runner, |_| {}).expect("run")
        else {
            panic!("expected completion");
        };

        assert_eq!(
            report.chosen_config.threads,
            Some(12),
            "t=12 (+6.4%) must win over t=3 (+3.5%)"
        );

        let fa_off_trial = report
            .trials
            .iter()
            .find(|t| {
                t.step == TunerStep::FlashAttn && t.config.flash_attn == Some(FlashAttnMode::Off)
            })
            .expect("fa=off trial");
        assert_eq!(
            fa_off_trial.outcome,
            TrialOutcome::RejectedSlower,
            "-50% tg with +0.1% pp must be RejectedSlower, not RejectedNoise"
        );

        let b128_trial = report
            .trials
            .iter()
            .find(|t| t.step == TunerStep::BatchSize && t.config.batch_size == Some(128))
            .expect("b=128 trial");
        assert_eq!(
            b128_trial.config.ubatch_size,
            Some(128),
            "b=128 must clamp implicit/explicit ubatch to 128"
        );
        let b512_trial = report
            .trials
            .iter()
            .find(|t| t.step == TunerStep::BatchSize && t.config.batch_size == Some(512))
            .expect("b=512 trial");
        assert_ne!(
            b512_trial.config.ubatch_size,
            Some(128),
            "b=512 must keep entry ubatch without contamination from b=128"
        );
        assert_eq!(report.chosen_config.batch_size, Some(512));

        assert_ne!(
            report.chosen_config.ubatch_size,
            Some(256),
            "cumulative tg drop below 97% of peak tg must be rejected"
        );

        let lc = report
            .profiles
            .iter()
            .find(|p| p.profile.goal == OptimizationGoal::LongContext)
            .expect("long context profile");
        assert!(
            lc.estimated_only,
            "LongContext profile mutated cache_type_k/v and mlock/no_mmap without measuring -> estimated_only must be true"
        );
    }

    #[test]
    fn kv_signature_normalizes_none_and_f16_and_baseline_oom_backs_off_igpu_none_ngl() {
        let mut a = EngineConfig::new("m.gguf");
        let mut b = EngineConfig::new("m.gguf");
        a.cache_type_k = None;
        a.cache_type_v = None;
        b.cache_type_k = Some(KvCacheType::F16);
        b.cache_type_v = Some(KvCacheType::F16);
        assert_eq!(
            config_bench_signature(&a),
            config_bench_signature(&b),
            "None and Some(F16) KV cache must share the same bench signature"
        );

        struct IgpuOomRunner {
            caps: BenchCapabilities,
            calls: RefCell<Vec<BenchRunParams>>,
        }
        impl BenchRunner for IgpuOomRunner {
            fn capabilities(&self) -> &BenchCapabilities {
                &self.caps
            }
            fn run_bench(
                &self,
                params: &BenchRunParams,
                _rem: Duration,
            ) -> Result<BenchMeasurement, BenchFailureKind> {
                self.calls.borrow_mut().push(params.clone());
                if params.gpu_layers.is_none() || params.gpu_layers.unwrap_or(0) > 0 {
                    return Err(BenchFailureKind::OutOfMemory {
                        detail: "vk::OutOfDeviceMemoryError".to_owned(),
                    });
                }
                Ok(BenchMeasurement {
                    pp_tokens_per_sec: 120.0,
                    tg_tokens_per_sec: 30.0,
                    pp_samples: vec![120.0],
                    tg_samples: vec![30.0],
                    repetitions: 1,
                    n_prompt: params.n_prompt,
                    n_gen: params.n_gen,
                    warmup_discarded: true,
                    elapsed_ms: 10,
                    throttling_detected: false,
                    build_number: None,
                    build_commit: None,
                    backends: Some("Vulkan".to_owned()),
                })
            }
            fn is_cancelled(&self) -> bool {
                false
            }
        }

        let mut hw = sample_hw(PowerState::Ac, None);
        hw.gpus.push(GpuInfo {
            name: "AMD Radeon Integrated".to_owned(),
            vendor: Some("AMD".to_owned()),
            kind: GpuKind::Integrated,
            vram_total_bytes: Detected::known(2 * 1024 * 1024 * 1024),
            vram_free_bytes: Detected::unknown("shared"),
            shared_memory_bytes: Detected::known(16 * 1024 * 1024 * 1024),
            backend: Detected::known("vulkan".to_owned()),
            engine_device_id: Some("Vulkan0".to_owned()),
            source: GpuSource::Merged,
        });
        let mut model = sample_model();
        model.metadata.context_length = 256;
        let caps = BenchCapabilities::from_help(
            REAL_BENCH_HELP_B13091,
            Some("b13091".to_owned()),
            vec!["vulkan".to_owned()],
        );
        let runner = IgpuOomRunner {
            caps,
            calls: RefCell::new(Vec::new()),
        };
        let input = TunerInput {
            hardware: &hw,
            model: &model,
            supported_server_flags: None,
            engine_version: Some("b13091"),
            binary_path: Path::new("llama-bench.exe"),
            options: TunerOptions::default(),
            cache_path: None,
            checkpoint_path: None,
        };
        let TunerOutcome::Completed(report) =
            run_autotune(&input, &runner, |_| {}).expect("iGPU baseline OOM must recover to ngl=0")
        else {
            panic!("expected completion");
        };
        assert_eq!(report.baseline_config.gpu_layers, Some(0));
        let light = report
            .profiles
            .iter()
            .find(|p| p.profile.goal == OptimizationGoal::Lightweight)
            .expect("lightweight profile");
        assert!(light.profile.config.batch_size.unwrap_or(0) <= 256);
        assert!(light.profile.config.ubatch_size.unwrap_or(0) <= 256);
    }

    #[test]
    fn cache_key_isolates_backends_kv_policy_and_length_prefixed_digest() {
        let dir =
            std::env::temp_dir().join(format!("speedia_tuner_cache_iso_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create dir");
        let cache_path = dir.join("bench_cache.json");

        // Same DXGI hardware (no engine backend in hardware yet) and same engine version "b13091",
        // first run with CPU llama-bench, second run with Vulkan llama-bench -> MUST NOT collide!
        let hw = sample_hw(PowerState::Ac, None);
        let model = sample_model();

        let cpu_caps = BenchCapabilities::from_help(
            REAL_BENCH_HELP_B13091,
            Some("b13091".to_owned()),
            vec!["cpu".to_owned()],
        );
        let cpu_runner = MockBenchRunner::new(cpu_caps);
        let input_cpu = TunerInput {
            hardware: &hw,
            model: &model,
            supported_server_flags: None,
            engine_version: Some("b13091"),
            binary_path: Path::new("cpu/llama-bench.exe"),
            options: TunerOptions::default(),
            cache_path: Some(cache_path.clone()),
            checkpoint_path: None,
        };
        let TunerOutcome::Completed(rep_cpu) =
            run_autotune(&input_cpu, &cpu_runner, |_| {}).expect("cpu run")
        else {
            panic!("expected completion");
        };
        assert!(!rep_cpu.from_cache);

        let vulkan_caps = BenchCapabilities::from_help(
            REAL_BENCH_HELP_B13091,
            Some("b13091".to_owned()),
            vec!["vulkan".to_owned()],
        );
        let vulkan_runner = MockBenchRunner::new(vulkan_caps);
        let input_vulkan = TunerInput {
            binary_path: Path::new("vulkan/llama-bench.exe"),
            ..input_cpu
        };
        let TunerOutcome::Completed(rep_vulkan) =
            run_autotune(&input_vulkan, &vulkan_runner, |_| {}).expect("vulkan run")
        else {
            panic!("expected completion");
        };
        assert!(
            !rep_vulkan.from_cache,
            "Vulkan llama-bench must NOT collide with cached CPU llama-bench of same version"
        );

        // A cached report with allow_kv_quality_loss=true must NOT match find_for_environment(..., false).
        let mut store = BenchCacheStore::new();
        let key_kv_loss = BenchCacheKey::build(&model, Some("b13091"), &hw, true);
        let mut rep_kv = *rep_cpu;
        rep_kv.cache_key = key_kv_loss.clone();
        rep_kv.cache_key_digest = key_kv_loss.digest();
        store.upsert(key_kv_loss, rep_kv);
        let probe_no_loss = BenchCacheKey::build(&model, Some("b13091"), &hw, false);
        assert!(
            store.find_for_environment(&probe_no_loss).is_none(),
            "find_for_environment(allow_kv_quality_loss=false) must not return an entry with allow_kv_quality_loss=true"
        );

        // Digest must resist delimiter collisions across adjacent string fields.
        let mut k1 = BenchCacheKey::build(&model, Some("b|1"), &hw, false);
        k1.quantization = "Q4".to_owned();
        let mut k2 = BenchCacheKey::build(&model, Some("1"), &hw, false);
        k2.quantization = "Q4|b".to_owned();
        assert_ne!(k1.digest(), k2.digest());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn checkpoint_resume_checks_binary_and_options_and_recovers_exhausted_budget() {
        let dir =
            std::env::temp_dir().join(format!("speedia_tuner_cp_compat_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create dir");
        let cp_path = dir.join("tuner_checkpoint.json");

        let hw = sample_hw(PowerState::Ac, Some(8));
        let model = sample_model();
        let caps = BenchCapabilities::from_help(
            REAL_BENCH_HELP_B13091,
            Some("b13091".to_owned()),
            vec!["cuda".to_owned()],
        );

        let mut r1 = MockBenchRunner::new(caps.clone());
        r1.cancel_after_calls = Some(2);
        let input1 = TunerInput {
            hardware: &hw,
            model: &model,
            supported_server_flags: None,
            engine_version: Some("b13091"),
            binary_path: Path::new("dir_a/llama-bench.exe"),
            options: TunerOptions {
                time_budget_secs: 60,
                ..TunerOptions::default()
            },
            cache_path: None,
            checkpoint_path: Some(cp_path.clone()),
        };
        let TunerOutcome::Cancelled { mut checkpoint } =
            run_autotune(&input1, &r1, |_| {}).expect("cancel")
        else {
            panic!("expected cancel");
        };
        // Simulate a previously budget-exhausted checkpoint (elapsed_ms >= 60_000).
        checkpoint.elapsed_ms = 90_000;
        checkpoint
            .save_to_path(&cp_path)
            .expect("save exhausted cp");

        // 1. Resuming with a DIFFERENT binary_path must NOT resume the stale checkpoint.
        let r_diff = MockBenchRunner::new(caps.clone());
        let mut saw_resumed = false;
        let input_diff_bin = TunerInput {
            hardware: &hw,
            model: &model,
            supported_server_flags: None,
            engine_version: Some("b13091"),
            binary_path: Path::new("dir_b/llama-bench.exe"),
            options: TunerOptions {
                resume: true,
                time_budget_secs: 60,
                ..TunerOptions::default()
            },
            cache_path: None,
            checkpoint_path: Some(cp_path.clone()),
        };
        let _ = run_autotune(&input_diff_bin, &r_diff, |ev| {
            if ev.resumed_from_checkpoint {
                saw_resumed = true;
            }
        })
        .expect("fresh run with different binary");
        assert!(
            !saw_resumed,
            "checkpoint from dir_a/llama-bench.exe must not be resumed for dir_b/llama-bench.exe"
        );

        // 2. Re-save exhausted checkpoint and resume with MATCHING binary & options:
        //    must resume AND execute remaining trials instead of finishing with budget_exhausted=true.
        checkpoint
            .save_to_path(&cp_path)
            .expect("re-save exhausted cp");
        let r_same = MockBenchRunner::new(caps);
        let mut resumed_seen = false;
        let input_same = TunerInput {
            hardware: &hw,
            model: &model,
            supported_server_flags: None,
            engine_version: Some("b13091"),
            binary_path: Path::new("dir_a/llama-bench.exe"),
            options: TunerOptions {
                resume: true,
                time_budget_secs: 60,
                ..TunerOptions::default()
            },
            cache_path: None,
            checkpoint_path: Some(cp_path.clone()),
        };
        let TunerOutcome::Completed(rep) = run_autotune(&input_same, &r_same, |ev| {
            if ev.resumed_from_checkpoint {
                resumed_seen = true;
            }
        })
        .expect("resume exhausted checkpoint") else {
            panic!("expected completion");
        };
        assert!(resumed_seen, "compatible checkpoint should be resumed");
        assert!(
            !rep.budget_exhausted,
            "resuming a previously budget-exhausted checkpoint should get a fresh session budget"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn enforces_exact_three_percent_threshold_budget_exhaustion_and_step2_oom_bisection() {
        use std::sync::atomic::AtomicUsize;

        struct FnBenchRunner<F> {
            caps: BenchCapabilities,
            calls: AtomicUsize,
            handler: F,
        }
        impl<F> FnBenchRunner<F>
        where
            F: Fn(&BenchRunParams, usize) -> Result<BenchMeasurement, BenchFailureKind>,
        {
            fn new(caps: BenchCapabilities, handler: F) -> Self {
                Self {
                    caps,
                    calls: AtomicUsize::new(0),
                    handler,
                }
            }
        }
        impl<F> BenchRunner for FnBenchRunner<F>
        where
            F: Fn(&BenchRunParams, usize) -> Result<BenchMeasurement, BenchFailureKind>,
        {
            fn capabilities(&self) -> &BenchCapabilities {
                &self.caps
            }
            fn run_bench(
                &self,
                params: &BenchRunParams,
                _remaining_budget: Duration,
            ) -> Result<BenchMeasurement, BenchFailureKind> {
                let call = self.calls.fetch_add(1, Ordering::Relaxed) + 1;
                (self.handler)(params, call)
            }
            fn is_cancelled(&self) -> bool {
                false
            }
        }

        let hw = sample_hw(PowerState::Ac, Some(8));
        let model = sample_model();
        let caps = BenchCapabilities::from_help(
            "  -t, --threads N\n  -ngl, --n-gpu-layers N\n  -b, --batch-size N\n  -ub, --ubatch-size N\n  -fa, --flash-attn 0|1\n  -ctk, --cache-type-k TYPE\n  -ctv, --cache-type-v TYPE\n",
            Some("b13091".to_owned()),
            vec!["Vulkan".to_owned()],
        );

        let make_meas = |tg: f64, pp: f64, backends: &str| BenchMeasurement {
            pp_tokens_per_sec: pp,
            tg_tokens_per_sec: tg,
            pp_samples: vec![pp],
            tg_samples: vec![tg],
            repetitions: 1,
            n_prompt: 128,
            n_gen: 64,
            warmup_discarded: false,
            elapsed_ms: 5,
            throttling_detected: false,
            build_number: Some(13091),
            build_commit: None,
            backends: Some(backends.to_owned()),
        };

        // 1. Exact 3% threshold: +2.9% -> RejectedNoise, +3.0% -> Accepted.
        let baseline_t = suggest_config(
            &hw,
            Some(&model),
            OptimizationGoal::Fast,
            None,
            "127.0.0.1",
            8080,
        )
        .config
        .threads
        .unwrap_or(8);
        let non_base_threads: Vec<u32> = thread_candidates(&hw)
            .into_iter()
            .filter(|&t| t != baseline_t)
            .collect();
        let noise_t = non_base_threads[0];
        let accept_t = non_base_threads[1];
        let runner_thresh = FnBenchRunner::new(caps.clone(), move |p, _| {
            let tg = if p.threads == Some(noise_t) {
                10.29 // +2.9% -> noise
            } else if p.threads == Some(accept_t) {
                10.30 // +3.0% -> accepted
            } else {
                10.0
            };
            Ok(make_meas(tg, 100.0, "Vulkan"))
        });
        let input_thresh = TunerInput {
            hardware: &hw,
            model: &model,
            supported_server_flags: None,
            engine_version: Some("b13091"),
            binary_path: Path::new("llama-bench.exe"),
            options: TunerOptions {
                time_budget_secs: 60,
                ..TunerOptions::default()
            },
            cache_path: None,
            checkpoint_path: None,
        };
        let TunerOutcome::Completed(rep) =
            run_autotune(&input_thresh, &runner_thresh, |_| {}).expect("threshold run")
        else {
            panic!("expected completion");
        };
        let t_noise = rep
            .trials
            .iter()
            .find(|t| t.step == TunerStep::Threads && t.config.threads == Some(noise_t))
            .expect("noise thread trial");
        assert_eq!(t_noise.outcome, TrialOutcome::RejectedNoise);
        let t_accept = rep
            .trials
            .iter()
            .find(|t| t.step == TunerStep::Threads && t.config.threads == Some(accept_t))
            .expect("accept thread trial");
        assert_eq!(t_accept.outcome, TrialOutcome::Accepted);
        assert_eq!(rep.chosen_config.threads, Some(accept_t));

        // 2. Step 2 multi-step OOM bisection backoff:
        //    Baseline (-ngl 29) OOMs -> baseline backoff (-ngl 14) succeeds with ceiling=29;
        //    Step 2 tries midpoint 21 -> OOMs inside Step 2 -> bisects 14..21 -> lands on 17!
        let runner_oom = FnBenchRunner::new(caps.clone(), |p, _| {
            let ngl = p.gpu_layers.unwrap_or(0);
            if ngl >= 18 {
                return Err(BenchFailureKind::OutOfMemory {
                    detail: "CUDA out of memory".to_owned(),
                });
            }
            let tg = if ngl == 0 { 10.0 } else { 15.0 + ngl as f64 };
            Ok(make_meas(tg, 100.0, "CUDA"))
        });
        let TunerOutcome::Completed(rep_oom) =
            run_autotune(&input_thresh, &runner_oom, |_| {}).expect("oom bisection run")
        else {
            panic!("expected completion");
        };
        assert!(
            rep_oom
                .trials
                .iter()
                .any(|t| t.step == TunerStep::GpuLayers && t.outcome == TrialOutcome::OutOfMemory),
            "expected Step 2 OOM trial"
        );
        let chosen_ngl = rep_oom.chosen_config.gpu_layers.unwrap_or(0);
        assert!(
            (15..18).contains(&chosen_ngl),
            "expected Step 2 bisection to find valid ngl in 15..18 (above baseline backoff 14), got {chosen_ngl}"
        );

        // 3. Budget exhaustion finalizes cleanly with best measured config and warning.
        let input_budget = TunerInput {
            options: TunerOptions {
                time_budget_secs: 5,
                ..TunerOptions::default()
            },
            ..input_thresh
        };
        let runner_budget = FnBenchRunner::new(caps, |_, call| {
            if call == 1 {
                Ok(make_meas(18.0, 120.0, "CPU"))
            } else {
                std::thread::sleep(Duration::from_millis(5_050));
                Err(BenchFailureKind::Timeout)
            }
        });
        let TunerOutcome::Completed(rep_budget) =
            run_autotune(&input_budget, &runner_budget, |_| {}).expect("budget run")
        else {
            panic!("expected completion on budget exhaustion");
        };
        assert!(rep_budget.budget_exhausted);
        assert!(
            rep_budget
                .warnings
                .iter()
                .any(|w| w.contains("Time budget")),
            "expected time budget warning, got: {:?}",
            rep_budget.warnings
        );
    }

    #[test]
    fn budget_exhaustion_persists_step_winner_for_resume() {
        use std::sync::{Mutex, atomic::AtomicUsize};

        struct FnBenchRunner<F> {
            caps: BenchCapabilities,
            calls: AtomicUsize,
            handler: F,
        }
        impl<F> FnBenchRunner<F>
        where
            F: Fn(&BenchRunParams, usize) -> Result<BenchMeasurement, BenchFailureKind>,
        {
            fn new(caps: BenchCapabilities, handler: F) -> Self {
                Self {
                    caps,
                    calls: AtomicUsize::new(0),
                    handler,
                }
            }
        }
        impl<F> BenchRunner for FnBenchRunner<F>
        where
            F: Fn(&BenchRunParams, usize) -> Result<BenchMeasurement, BenchFailureKind>,
        {
            fn capabilities(&self) -> &BenchCapabilities {
                &self.caps
            }
            fn run_bench(
                &self,
                params: &BenchRunParams,
                _remaining_budget: Duration,
            ) -> Result<BenchMeasurement, BenchFailureKind> {
                let call = self.calls.fetch_add(1, Ordering::Relaxed) + 1;
                (self.handler)(params, call)
            }
            fn is_cancelled(&self) -> bool {
                false
            }
        }

        let dir = std::env::temp_dir().join(format!(
            "speedia_tuner_budget_winner_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create dir");
        let cp_path = dir.join("tuner_checkpoint.json");
        let hw = sample_hw(PowerState::Ac, Some(8));
        let model = sample_model();
        let caps = BenchCapabilities::from_help(
            "  -t, --threads N\n  -ngl, --n-gpu-layers N\n  -b, --batch-size N\n  -ub, --ubatch-size N\n  -fa, --flash-attn 0|1\n  -ctk, --cache-type-k TYPE\n  -ctv, --cache-type-v TYPE\n",
            Some("b13091".to_owned()),
            vec!["Vulkan".to_owned()],
        );
        let make_meas = |tg: f64, pp: f64| BenchMeasurement {
            pp_tokens_per_sec: pp,
            tg_tokens_per_sec: tg,
            pp_samples: vec![pp],
            tg_samples: vec![tg],
            repetitions: 1,
            n_prompt: 128,
            n_gen: 64,
            warmup_discarded: false,
            elapsed_ms: 5,
            throttling_detected: false,
            build_number: Some(13091),
            build_commit: None,
            backends: Some("Vulkan".to_owned()),
        };

        let baseline_t = suggest_config(
            &hw,
            Some(&model),
            OptimizationGoal::Fast,
            None,
            "127.0.0.1",
            8080,
        )
        .config
        .threads
        .unwrap_or(6);
        let non_base_threads: Vec<u32> = thread_candidates(&hw)
            .into_iter()
            .filter(|&t| t != baseline_t)
            .collect();
        let winner_t = non_base_threads[0];
        let timeout_t = non_base_threads[1];

        let runner1 = FnBenchRunner::new(caps.clone(), move |p, _| {
            if p.threads == Some(winner_t) {
                Ok(make_meas(15.0, 120.0))
            } else if p.threads == Some(timeout_t) {
                std::thread::sleep(Duration::from_millis(5_050));
                Err(BenchFailureKind::Timeout)
            } else {
                Ok(make_meas(10.0, 100.0))
            }
        });
        let input1 = TunerInput {
            hardware: &hw,
            model: &model,
            supported_server_flags: None,
            engine_version: Some("b13091"),
            binary_path: Path::new("llama-bench.exe"),
            options: TunerOptions {
                time_budget_secs: 5,
                ..TunerOptions::default()
            },
            cache_path: None,
            checkpoint_path: Some(cp_path.clone()),
        };
        let TunerOutcome::Completed(rep1) =
            run_autotune(&input1, &runner1, |_| {}).expect("first run with budget exhaustion")
        else {
            panic!("expected completion on budget exhaustion");
        };
        assert!(rep1.budget_exhausted);
        assert_eq!(rep1.chosen_config.threads, Some(winner_t));

        let (saved_cp, warn) = TunerCheckpoint::load_or_quarantine(&cp_path);
        assert!(warn.is_none(), "unexpected checkpoint warning: {warn:?}");
        let saved_cp = saved_cp.expect("checkpoint should remain on budget exhaustion");
        assert_eq!(
            saved_cp
                .current_best_config
                .as_ref()
                .and_then(|c| c.threads),
            Some(winner_t),
            "checkpoint on disk must persist the Step 1 winner when budget exhausts"
        );

        let winner_trial_cfg = rep1
            .trials
            .iter()
            .find(|t| t.step == TunerStep::Threads && t.config.threads == Some(winner_t))
            .expect("winner trial recorded")
            .config
            .clone();
        let winner_params = BenchRunParams::from_config_with_layers(
            &winner_trial_cfg,
            &BenchWorkload::for_hardware(&hw, &input1.options),
            Some(model.metadata.n_layer),
        );

        let seen_params = Mutex::new(Vec::new());
        let runner2 = FnBenchRunner::new(caps, |p, _| {
            seen_params
                .lock()
                .expect("seen_params lock")
                .push(p.clone());
            Ok(make_meas(10.0, 100.0))
        });
        let input2 = TunerInput {
            options: TunerOptions {
                resume: true,
                time_budget_secs: 60,
                ..TunerOptions::default()
            },
            ..input1
        };
        let TunerOutcome::Completed(rep2) =
            run_autotune(&input2, &runner2, |_| {}).expect("resumed run")
        else {
            panic!("expected resumed completion");
        };
        assert!(
            !seen_params
                .lock()
                .expect("seen_params lock")
                .contains(&winner_params),
            "winner candidate from previous run should not be re-benchmarked on resume"
        );
        assert_eq!(
            rep2.chosen_config.threads,
            Some(winner_t),
            "resumed report must retain the Step 1 winner"
        );
        assert!(
            (rep2.chosen_tg_tps - 15.0).abs() < 1e-6,
            "expected winning tg=15.0 to survive resume, got {}",
            rep2.chosen_tg_tps
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_autotune_with_io_lock_never_holds_lock_during_bench_and_avoids_reintroducing_cleared_cache()
     {
        let dir =
            std::env::temp_dir().join(format!("speedia_tuner_io_lock_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create dir");
        let cache_path = dir.join("bench_cache.json");
        let cp_path = dir.join("tuner_checkpoint.json");

        let hw = sample_hw(PowerState::Ac, None);
        let model = sample_model();
        let mut stale_model = sample_model();
        stale_model.path = "stale_other_model.gguf".to_owned();
        let stale_key = BenchCacheKey::build_full(
            &stale_model,
            Some("b13091"),
            &["CPU".to_owned()],
            &hw,
            false,
            Some(OptimizationGoal::Fast),
            None,
        );
        let stale_cfg = EngineConfig::new(&stale_model.path);
        let stale_meas = BenchMeasurement {
            pp_tokens_per_sec: 100.0,
            tg_tokens_per_sec: 10.0,
            pp_samples: vec![100.0],
            tg_samples: vec![10.0],
            repetitions: 1,
            n_prompt: 128,
            n_gen: 64,
            warmup_discarded: false,
            elapsed_ms: 5,
            throttling_detected: false,
            build_number: Some(13091),
            build_commit: None,
            backends: Some("CPU".to_owned()),
        };
        let stale_report = TunerReport {
            schema: TUNER_REPORT_SCHEMA_V2.to_owned(),
            cache_key: stale_key.clone(),
            cache_key_digest: stale_key.digest(),
            from_cache: false,
            completed: true,
            budget_exhausted: false,
            steps_done: None,
            steps_total: None,
            saved_to_cache: false,
            selected_goal: OptimizationGoal::Fast,
            model_name: "stale".to_owned(),
            quantization: "Q4_K_M".to_owned(),
            engine_version: Some("b13091".to_owned()),
            power_state: Some(PowerState::Ac),
            extended_thermal_test: false,
            throttling_detected: false,
            elapsed_ms: 5,
            defaults_config: None,
            defaults_pp_tps: None,
            defaults_tg_tps: None,
            baseline_config: stale_cfg.clone(),
            baseline_pp_tps: 100.0,
            baseline_tg_tps: 10.0,
            chosen_config: stale_cfg.clone(),
            chosen_pp_tps: 100.0,
            chosen_tg_tps: 10.0,
            tg_improvement_percent: 0.0,
            pp_improvement_percent: 0.0,
            tg_delta_vs_defaults_percent: None,
            pp_delta_vs_defaults_percent: None,
            tg_delta_vs_heuristic_percent: 0.0,
            pp_delta_vs_heuristic_percent: 0.0,
            defaults_were_already_best: false,
            heuristic_was_already_best: true,
            profiles: generate_three_profiles(
                &hw,
                &stale_model,
                None,
                Some("b13091"),
                &stale_cfg,
                &stale_meas,
                &[],
            ),
            trials: Vec::new(),
            alternatives: Vec::new(),
            warnings: Vec::new(),
        };
        let mut init_store = BenchCacheStore::new();
        init_store.upsert(stale_key.clone(), stale_report);
        init_store
            .save_to_path(&cache_path)
            .expect("save stale cache");

        struct ClearDuringBenchRunner<'a> {
            caps: BenchCapabilities,
            io_lock: &'a Mutex<()>,
            cache_path: &'a Path,
            cleared: AtomicBool,
        }
        impl BenchRunner for ClearDuringBenchRunner<'_> {
            fn capabilities(&self) -> &BenchCapabilities {
                &self.caps
            }
            fn run_bench(
                &self,
                _params: &BenchRunParams,
                _remaining_budget: Duration,
            ) -> Result<BenchMeasurement, BenchFailureKind> {
                let guard = self
                    .io_lock
                    .try_lock()
                    .expect("bench_io_lock must NOT be held while running llama-bench");
                if !self.cleared.swap(true, Ordering::SeqCst) {
                    let mut store = BenchCacheStore::load_or_quarantine(self.cache_path).0;
                    store.clear();
                    store
                        .save_to_path(self.cache_path)
                        .expect("clear cache mid-bench");
                }
                drop(guard);
                Ok(BenchMeasurement {
                    pp_tokens_per_sec: 120.0,
                    tg_tokens_per_sec: 15.0,
                    pp_samples: vec![120.0],
                    tg_samples: vec![15.0],
                    repetitions: 1,
                    n_prompt: 128,
                    n_gen: 64,
                    warmup_discarded: false,
                    elapsed_ms: 5,
                    throttling_detected: false,
                    build_number: Some(13091),
                    build_commit: None,
                    backends: Some("CPU".to_owned()),
                })
            }
            fn is_cancelled(&self) -> bool {
                false
            }
        }

        let io_lock = Mutex::new(());
        let caps = BenchCapabilities::from_help(
            "  -t, --threads N\n",
            Some("b13091".to_owned()),
            vec!["CPU".to_owned()],
        );
        let runner = ClearDuringBenchRunner {
            caps,
            io_lock: &io_lock,
            cache_path: &cache_path,
            cleared: AtomicBool::new(false),
        };
        let input = TunerInput {
            hardware: &hw,
            model: &model,
            supported_server_flags: None,
            engine_version: Some("b13091"),
            binary_path: Path::new("llama-bench.exe"),
            options: TunerOptions {
                time_budget_secs: 30,
                ..TunerOptions::default()
            },
            cache_path: Some(cache_path.clone()),
            checkpoint_path: Some(cp_path),
        };
        let TunerOutcome::Completed(_) =
            run_autotune_with_io_lock(&input, &runner, Some(&io_lock), |_| {})
                .expect("run with io lock")
        else {
            panic!("expected completion");
        };

        let (final_store, warn) = BenchCacheStore::load_or_quarantine(&cache_path);
        assert!(warn.is_none(), "unexpected cache warning: {warn:?}");
        assert!(
            final_store.find(&stale_key).is_none(),
            "stale cache entry cleared mid-run must not be reintroduced"
        );
        assert_eq!(final_store.entries.len(), 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resume_ignores_rejected_trials_when_rebuilding_peak_tg_and_peak_pp() {
        let dir =
            std::env::temp_dir().join(format!("speedia_tuner_peak_resume_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create dir");
        let cp_path = dir.join("tuner_checkpoint.json");

        let hw = sample_hw(PowerState::Ac, None);
        let model = sample_model();
        let caps = BenchCapabilities::from_help(
            "  -t, --threads N\n  -fa, --flash-attn 0|1\n",
            Some("b13091".to_owned()),
            vec!["CPU".to_owned()],
        );
        let opts = TunerOptions {
            resume: true,
            time_budget_secs: 60,
            ..TunerOptions::default()
        };
        let workload = BenchWorkload::for_hardware(&hw, &opts);
        let cache_key = BenchCacheKey::build_full(
            &model,
            Some("b13091"),
            &caps.backends,
            &hw,
            false,
            Some(OptimizationGoal::Fast),
            Some(&workload),
        );

        let mut base_cfg = suggest_config(
            &hw,
            Some(&model),
            OptimizationGoal::Fast,
            None,
            "127.0.0.1",
            8080,
        )
        .config;
        base_cfg.model_path = model.path.clone();

        let make_meas = |tg: f64, pp: f64| BenchMeasurement {
            pp_tokens_per_sec: pp,
            tg_tokens_per_sec: tg,
            pp_samples: vec![pp],
            tg_samples: vec![tg],
            repetitions: 1,
            n_prompt: 128,
            n_gen: 64,
            warmup_discarded: false,
            elapsed_ms: 5,
            throttling_detected: false,
            build_number: Some(13091),
            build_commit: None,
            backends: Some("CPU".to_owned()),
        };

        let base_meas = make_meas(10.0, 100.0);
        let mut rejected_slower_cfg = base_cfg.clone();
        rejected_slower_cfg.threads = Some(2);
        let mut rejected_noise_cfg = base_cfg.clone();
        rejected_noise_cfg.threads = Some(3);

        let cp = TunerCheckpoint {
            schema: TUNER_CHECKPOINT_SCHEMA_V2.to_owned(),
            cache_key,
            model_path: model.path.clone(),
            binary_path: "llama-bench.exe".to_owned(),
            options: opts.clone(),
            created_at_unix_ms: 1,
            updated_at_unix_ms: 2,
            elapsed_ms: 100,
            defaults_attempted: true,
            defaults_config: None,
            defaults_measurement: None,
            baseline_config: Some(base_cfg.clone()),
            baseline_measurement: Some(base_meas.clone()),
            current_best_config: Some(base_cfg.clone()),
            current_best_measurement: Some(base_meas.clone()),
            current_step_index: 4,
            completed_trials: vec![
                BenchTrial {
                    step: TunerStep::Baseline,
                    candidate_label: "Baseline".to_owned(),
                    config: base_cfg.clone(),
                    measurement: Some(base_meas),
                    outcome: TrialOutcome::Baseline,
                    tg_delta_percent: Some(0.0),
                    pp_delta_percent: Some(0.0),
                    note: None,
                },
                BenchTrial {
                    step: TunerStep::Threads,
                    candidate_label: "Rejected slower spike".to_owned(),
                    config: rejected_slower_cfg.clone(),
                    measurement: Some(make_meas(5.0, 1_000.0)),
                    outcome: TrialOutcome::RejectedSlower,
                    tg_delta_percent: Some(-50.0),
                    pp_delta_percent: Some(900.0),
                    note: None,
                },
                BenchTrial {
                    step: TunerStep::Threads,
                    candidate_label: "Rejected noise spike".to_owned(),
                    config: rejected_noise_cfg.clone(),
                    measurement: Some(make_meas(10.1, 1_000.0)),
                    outcome: TrialOutcome::RejectedNoise,
                    tg_delta_percent: Some(1.0),
                    pp_delta_percent: Some(900.0),
                    note: None,
                },
            ],
            tested_signatures: vec![
                config_bench_signature(&base_cfg),
                config_bench_signature(&rejected_slower_cfg),
                config_bench_signature(&rejected_noise_cfg),
            ],
            oom_ngl_ceiling: None,
            last_ok_ngl: None,
            step3_batch_done: false,
            warnings: Vec::new(),
        };
        cp.save_to_path(&cp_path).expect("save checkpoint");

        struct FaRunner {
            caps: BenchCapabilities,
            meas: BenchMeasurement,
        }
        impl BenchRunner for FaRunner {
            fn capabilities(&self) -> &BenchCapabilities {
                &self.caps
            }
            fn run_bench(
                &self,
                _params: &BenchRunParams,
                _remaining_budget: Duration,
            ) -> Result<BenchMeasurement, BenchFailureKind> {
                Ok(self.meas.clone())
            }
            fn is_cancelled(&self) -> bool {
                false
            }
        }

        let runner = FaRunner {
            caps,
            // +50% tg with identical pp=100.0: must be Accepted unless peak_pp was inflated to 1000.0.
            meas: make_meas(15.0, 100.0),
        };
        let input = TunerInput {
            hardware: &hw,
            model: &model,
            supported_server_flags: None,
            engine_version: Some("b13091"),
            binary_path: Path::new("llama-bench.exe"),
            options: opts,
            cache_path: None,
            checkpoint_path: Some(cp_path),
        };

        let TunerOutcome::Completed(rep) =
            run_autotune(&input, &runner, |_| {}).expect("resume succeeds")
        else {
            panic!("expected completion");
        };
        let fa_trial = rep
            .trials
            .iter()
            .find(|t| t.step == TunerStep::FlashAttn)
            .expect("FlashAttn trial recorded");
        assert_eq!(
            fa_trial.outcome,
            TrialOutcome::Accepted,
            "FlashAttn (+50% tg, unchanged pp=100) must not be rejected due to RejectedSlower/RejectedNoise pp spike"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn t01_defaults_measured_first_minimal_flags_when_defaults_win_and_v1_cache_invalidated() {
        let dir = std::env::temp_dir().join(format!("speedia_t01_core_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create dir");

        // 1. Legacy v1 bench_cache.json and tuner_checkpoint.json must be invalidated cleanly with notice.
        let legacy_cache = dir.join("bench_cache.json");
        fs::write(
            &legacy_cache,
            r#"{"schema":"speedia.bench_cache.v1","entries":[{"id":"legacy"}]}"#,
        )
        .expect("write legacy v1 cache");
        let (store, warn) = BenchCacheStore::load_or_quarantine(&legacy_cache);
        assert_eq!(store.schema, BENCH_CACHE_SCHEMA_V2);
        assert!(store.entries.is_empty());
        let warn_msg = warn.expect("expected upgrade invalidation warning");
        assert!(
            warn_msg.contains(BENCH_CACHE_SCHEMA_V1) && warn_msg.contains("invalidated 1"),
            "unexpected legacy cache warning: {warn_msg}"
        );

        let legacy_cp = dir.join("tuner_checkpoint.json");
        fs::write(&legacy_cp, r#"{"schema":"speedia.tuner_checkpoint.v1"}"#)
            .expect("write legacy v1 checkpoint");
        let (cp, cp_warn) = TunerCheckpoint::load_or_quarantine(&legacy_cp);
        assert!(cp.is_none());
        assert!(
            cp_warn
                .as_deref()
                .is_some_and(|w| w.contains(TUNER_CHECKPOINT_SCHEMA_V1)),
            "expected legacy checkpoint warning, got: {cp_warn:?}"
        );

        // 2. First candidate must invoke llama-bench with NO tuning flags; when defaults beat
        //    heuristic (and no step beats defaults by >= 3%), defaults win with minimal flags.
        struct DefaultsWinRunner {
            caps: BenchCapabilities,
            calls: RefCell<Vec<BenchRunParams>>,
        }
        impl BenchRunner for DefaultsWinRunner {
            fn capabilities(&self) -> &BenchCapabilities {
                &self.caps
            }
            fn run_bench(
                &self,
                params: &BenchRunParams,
                _rem: Duration,
            ) -> Result<BenchMeasurement, BenchFailureKind> {
                self.calls.borrow_mut().push(params.clone());
                let is_defaults = params.threads.is_none()
                    && params.gpu_layers.is_none()
                    && params.batch_size.is_none()
                    && params.ubatch_size.is_none()
                    && params.flash_attn.is_none()
                    && params.cache_type_k.is_none()
                    && params.cache_type_v.is_none()
                    && !params.no_mmap
                    && !params.mlock;
                let (tg, pp) = if is_defaults {
                    (12.4, 83.5)
                } else {
                    (11.2, 80.0)
                };
                Ok(BenchMeasurement {
                    pp_tokens_per_sec: pp,
                    tg_tokens_per_sec: tg,
                    pp_samples: vec![pp],
                    tg_samples: vec![tg],
                    repetitions: params.repetitions,
                    n_prompt: params.n_prompt,
                    n_gen: params.n_gen,
                    warmup_discarded: true,
                    elapsed_ms: 10,
                    throttling_detected: false,
                    build_number: Some(13091),
                    build_commit: None,
                    backends: Some("Vulkan".to_owned()),
                })
            }
            fn is_cancelled(&self) -> bool {
                false
            }
        }

        let hw = sample_hw(PowerState::Ac, None);
        let model = sample_model();
        let caps = BenchCapabilities::from_help(
            REAL_BENCH_HELP_B13091,
            Some("b13091".to_owned()),
            vec!["vulkan".to_owned()],
        );
        let runner = DefaultsWinRunner {
            caps,
            calls: RefCell::new(Vec::new()),
        };
        let input = TunerInput {
            hardware: &hw,
            model: &model,
            supported_server_flags: None,
            engine_version: Some("b13091"),
            binary_path: Path::new("llama-bench.exe"),
            options: TunerOptions::default(),
            cache_path: Some(legacy_cache.clone()),
            checkpoint_path: None,
        };
        let TunerOutcome::Completed(report) =
            run_autotune(&input, &runner, |_| {}).expect("defaults win run")
        else {
            panic!("expected completion");
        };

        // First call must have zero tuning flags.
        let first_call = runner.calls.borrow()[0].clone();
        let first_args = build_llama_bench_args(&first_call, Some(&runner.caps), false);
        for forbidden in ["-t", "-ngl", "-b", "-ub", "-fa", "-ctk", "-ctv", "-lm"] {
            assert!(
                !first_args.iter().any(|a| a == forbidden),
                "first defaults call must not pass '{forbidden}': {first_args:?}"
            );
        }

        assert_eq!(report.schema, TUNER_REPORT_SCHEMA_V2);
        assert!(report.defaults_were_already_best);
        assert!(!report.heuristic_was_already_best);
        assert_eq!(report.defaults_tg_tps, Some(12.4));
        assert_eq!(report.baseline_tg_tps, 11.2);
        assert_eq!(report.tg_delta_vs_defaults_percent, Some(0.0));
        assert!(report.tg_delta_vs_heuristic_percent > 10.0);
        assert_eq!(report.tg_improvement_percent, 0.0);
        assert!(
            is_llama_defaults_config(&report.chosen_config),
            "winning Fast profile must use minimal flags when llama.cpp defaults win: {:?}",
            report.chosen_config
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn t02_partial_cache_saved_on_budget_exhaustion_upgraded_on_resume_and_never_overwrites_complete()
     {
        use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

        struct BudgetFnRunner<F> {
            caps: BenchCapabilities,
            calls: AtomicUsize,
            handler: F,
        }
        impl<F> BenchRunner for BudgetFnRunner<F>
        where
            F: Fn(&BenchRunParams, usize) -> Result<BenchMeasurement, BenchFailureKind>,
        {
            fn capabilities(&self) -> &BenchCapabilities {
                &self.caps
            }
            fn run_bench(
                &self,
                params: &BenchRunParams,
                _rem: Duration,
            ) -> Result<BenchMeasurement, BenchFailureKind> {
                let n = self.calls.fetch_add(1, AtomicOrdering::Relaxed) + 1;
                (self.handler)(params, n)
            }
            fn is_cancelled(&self) -> bool {
                false
            }
        }

        let dir = std::env::temp_dir().join(format!("speedia_t02_partial_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create dir");
        let cache_path = dir.join("bench_cache.json");
        let cp_path = dir.join("tuner_checkpoint.json");

        let hw = sample_hw(PowerState::Ac, None);
        let model = sample_model();
        let caps = BenchCapabilities::from_help(
            REAL_BENCH_HELP_B13091,
            Some("b13091".to_owned()),
            vec!["cpu".to_owned()],
        );
        let make_meas = |tg: f64, pp: f64| BenchMeasurement {
            pp_tokens_per_sec: pp,
            tg_tokens_per_sec: tg,
            pp_samples: vec![pp],
            tg_samples: vec![tg],
            repetitions: 1,
            n_prompt: 128,
            n_gen: 64,
            warmup_discarded: true,
            elapsed_ms: 5,
            throttling_detected: false,
            build_number: Some(13091),
            build_commit: None,
            backends: Some("CPU".to_owned()),
        };

        // 1. Run that exhausts budget mid-way -> saves complete=false to bench_cache.json + keeps checkpoint.
        let runner_partial = BudgetFnRunner {
            caps: caps.clone(),
            calls: AtomicUsize::new(0),
            handler: |p: &BenchRunParams, call: usize| {
                if call <= 3 {
                    let tg = if p.threads == Some(3) { 25.0 } else { 20.0 };
                    Ok(make_meas(tg, 120.0))
                } else {
                    std::thread::sleep(Duration::from_millis(5_050));
                    Err(BenchFailureKind::Timeout)
                }
            },
        };
        let input_partial = TunerInput {
            hardware: &hw,
            model: &model,
            supported_server_flags: None,
            engine_version: Some("b13091"),
            binary_path: Path::new("llama-bench.exe"),
            options: TunerOptions {
                time_budget_secs: 5,
                ..TunerOptions::default()
            },
            cache_path: Some(cache_path.clone()),
            checkpoint_path: Some(cp_path.clone()),
        };
        let TunerOutcome::Completed(rep_partial) =
            run_autotune(&input_partial, &runner_partial, |_| {}).expect("partial run")
        else {
            panic!("expected partial completion");
        };
        assert!(rep_partial.budget_exhausted);
        assert!(!rep_partial.completed);
        assert!(rep_partial.saved_to_cache);
        assert!(cp_path.is_file(), "checkpoint must remain for --resume");

        let (store1, warn1) = BenchCacheStore::load_or_quarantine(&cache_path);
        assert!(warn1.is_none(), "unexpected cache warning: {warn1:?}");
        assert_eq!(store1.entries.len(), 1);
        let partial_entry = &store1.entries[0];
        assert!(!partial_entry.complete);
        assert_eq!(partial_entry.steps_done, Some(3));
        assert!(partial_entry.steps_total.unwrap_or(0) >= 3);

        // Verify serde backward compatibility: omitting `complete` defaults to `true`.
        let mut entry_json = serde_json::to_value(partial_entry).expect("serialize entry");
        entry_json
            .as_object_mut()
            .expect("entry object")
            .remove("complete");
        let parsed_default: BenchCacheEntry =
            serde_json::from_value(entry_json).expect("deserialize entry without complete");
        assert!(parsed_default.complete);

        // 2. Resume completes the run -> replaces partial entry with complete=true and removes checkpoint.
        let runner_complete = BudgetFnRunner {
            caps: caps.clone(),
            calls: AtomicUsize::new(0),
            handler: |p: &BenchRunParams, _: usize| {
                let tg = if p.threads == Some(5) { 30.0 } else { 20.0 };
                Ok(make_meas(tg, 140.0))
            },
        };
        let input_resume = TunerInput {
            options: TunerOptions {
                resume: true,
                time_budget_secs: 60,
                ..TunerOptions::default()
            },
            ..input_partial.clone()
        };
        let TunerOutcome::Completed(rep_complete) =
            run_autotune(&input_resume, &runner_complete, |_| {}).expect("resume complete")
        else {
            panic!("expected full completion");
        };
        assert!(rep_complete.completed);
        assert!(!rep_complete.budget_exhausted);
        assert!(rep_complete.saved_to_cache);
        assert!(!cp_path.exists());

        let (store2, _) = BenchCacheStore::load_or_quarantine(&cache_path);
        assert_eq!(store2.entries.len(), 1);
        assert!(store2.entries[0].complete);
        let complete_tg = store2.entries[0].report.chosen_tg_tps;

        // 3. Subsequent partial run (force_rerun + exhausted budget) must NEVER overwrite complete entry.
        let runner_partial2 = BudgetFnRunner {
            caps,
            calls: AtomicUsize::new(0),
            handler: |_: &BenchRunParams, call: usize| {
                if call <= 2 {
                    Ok(make_meas(10.0, 90.0))
                } else {
                    std::thread::sleep(Duration::from_millis(5_050));
                    Err(BenchFailureKind::Timeout)
                }
            },
        };
        let input_partial2 = TunerInput {
            options: TunerOptions {
                force_rerun: true,
                time_budget_secs: 5,
                ..TunerOptions::default()
            },
            ..input_partial
        };
        let TunerOutcome::Completed(rep_partial2) =
            run_autotune(&input_partial2, &runner_partial2, |_| {}).expect("second partial run")
        else {
            panic!("expected second partial completion");
        };
        assert!(rep_partial2.budget_exhausted);
        assert!(
            !rep_partial2.saved_to_cache,
            "partial run must not overwrite existing complete cache entry"
        );
        let (store3, _) = BenchCacheStore::load_or_quarantine(&cache_path);
        assert_eq!(store3.entries.len(), 1);
        assert!(store3.entries[0].complete);
        assert_eq!(store3.entries[0].report.chosen_tg_tps, complete_tg);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn t03_adaptive_budget_pre_estimation_warning_and_early_stop_pruning() {
        // 1. Adaptive budget formula: clamp(ceil(est * 1.2), 600, 1800)
        assert_eq!(compute_adaptive_budget_secs(100), 600);
        assert_eq!(compute_adaptive_budget_secs(500), 600);
        assert_eq!(compute_adaptive_budget_secs(700), 840);
        assert_eq!(compute_adaptive_budget_secs(1_400), 1_680);
        assert_eq!(compute_adaptive_budget_secs(2_000), 1_800);

        struct SimulatedSlowRunner {
            caps: BenchCapabilities,
            simulated_trial_ms: u64,
            calls: RefCell<Vec<BenchRunParams>>,
        }

        impl BenchRunner for SimulatedSlowRunner {
            fn capabilities(&self) -> &BenchCapabilities {
                &self.caps
            }

            fn run_bench(
                &self,
                params: &BenchRunParams,
                _remaining_budget: Duration,
            ) -> Result<BenchMeasurement, BenchFailureKind> {
                self.calls.borrow_mut().push(params.clone());
                // Constant performance across all candidates so early-stopping triggers
                // after MAX_CONSECUTIVE_NON_IMPROVING (2) trials per multi-candidate step.
                Ok(BenchMeasurement {
                    pp_tokens_per_sec: 120.0,
                    tg_tokens_per_sec: 20.0,
                    pp_samples: vec![120.0, 120.0, 120.0],
                    tg_samples: vec![20.0, 20.0, 20.0],
                    repetitions: 3,
                    n_prompt: params.n_prompt,
                    n_gen: params.n_gen,
                    warmup_discarded: true,
                    elapsed_ms: self.simulated_trial_ms,
                    throttling_detected: false,
                    build_number: Some(13091),
                    build_commit: None,
                    backends: Some("Vulkan".to_owned()),
                })
            }

            fn is_cancelled(&self) -> bool {
                false
            }
        }

        let hw = sample_hw(PowerState::Ac, Some(8));
        let model = sample_model();
        let caps = BenchCapabilities::from_help(
            REAL_BENCH_HELP_B13091,
            Some("b13091".to_owned()),
            vec!["vulkan".to_owned()],
        );

        // 2. Default (non-explicit) budget adapts upward from 600s when 50s/trial exceeds 600s.
        let runner_adapt = SimulatedSlowRunner {
            caps: caps.clone(),
            simulated_trial_ms: 50_000,
            calls: RefCell::new(Vec::new()),
        };
        let mut adapt_events = Vec::new();
        let input_adapt = TunerInput {
            hardware: &hw,
            model: &model,
            supported_server_flags: None,
            engine_version: Some("b13091"),
            binary_path: Path::new("llama-bench.exe"),
            options: TunerOptions::default(),
            cache_path: None,
            checkpoint_path: None,
        };
        let TunerOutcome::Completed(rep_adapt) =
            run_autotune(&input_adapt, &runner_adapt, |ev| adapt_events.push(ev))
                .expect("adaptive run")
        else {
            panic!("expected completion");
        };
        assert!(
            adapt_events
                .iter()
                .any(|ev| ev.budget_secs > DEFAULT_TIME_BUDGET_SECS
                    && ev.budget_secs <= ADAPTIVE_BUDGET_MAX_SECS),
            "default budget must adapt within 600..=1800 when estimated duration > 600s"
        );
        assert!(
            adapt_events.iter().any(|ev| ev
                .notice
                .as_deref()
                .is_some_and(|n| n.contains("adapted default time budget"))),
            "pre-estimation must emit an adaptive budget notice on progress"
        );
        assert!(
            rep_adapt
                .warnings
                .iter()
                .any(|w| w.contains("adapted default time budget")),
            "adaptive budget adjustment should be recorded in report warnings"
        );

        // Early-stopping must prune batch/ubatch/gpu steps after 2 consecutive non-improving trials.
        let batch_trials = rep_adapt
            .trials
            .iter()
            .filter(|t| t.step == TunerStep::BatchSize)
            .count();
        assert_eq!(
            batch_trials, 2,
            "BatchSize step should early-stop after 2 consecutive non-improving trials, ran {batch_trials}"
        );
        let ubatch_trials = rep_adapt
            .trials
            .iter()
            .filter(|t| t.step == TunerStep::UbatchSize)
            .count();
        assert_eq!(
            ubatch_trials, 2,
            "UbatchSize step should early-stop after 2 consecutive non-improving trials, ran {ubatch_trials}"
        );
        let thread_trials = rep_adapt
            .trials
            .iter()
            .filter(|t| t.step == TunerStep::Threads)
            .count();
        assert!(
            thread_trials <= 2,
            "Threads step with <= 3 focused candidates and early-stop should run <= 2 trials, ran {thread_trials}"
        );

        // 3. Explicit user budget (600s) is ALWAYS respected (never expanded) and warns with --budget-secs.
        let runner_explicit = SimulatedSlowRunner {
            caps,
            simulated_trial_ms: 50_000,
            calls: RefCell::new(Vec::new()),
        };
        let mut explicit_events = Vec::new();
        let input_explicit = TunerInput {
            options: TunerOptions {
                time_budget_secs: DEFAULT_TIME_BUDGET_SECS,
                time_budget_explicit: true,
                ..TunerOptions::default()
            },
            ..input_adapt
        };
        let TunerOutcome::Completed(rep_explicit) =
            run_autotune(&input_explicit, &runner_explicit, |ev| {
                explicit_events.push(ev)
            })
            .expect("explicit budget run")
        else {
            panic!("expected completion");
        };
        assert!(
            explicit_events
                .iter()
                .all(|ev| ev.budget_secs == DEFAULT_TIME_BUDGET_SECS),
            "explicit user time budget must never be overridden by adaptive expansion"
        );
        assert!(
            explicit_events.iter().any(|ev| ev
                .notice
                .as_deref()
                .is_some_and(|n| n.contains("--budget-secs"))),
            "must emit pre-estimation warning suggesting --budget-secs when estimate > explicit budget"
        );
        assert!(
            rep_explicit
                .warnings
                .iter()
                .any(|w| w.contains("--budget-secs")),
            "report warnings must retain --budget-secs suggestion"
        );
    }

    #[test]
    fn t04_derived_profiles_distinguish_measured_vs_estimated_and_never_copy_raw_fast() {
        let hw = sample_hw(PowerState::Ac, None);
        let model = sample_model();

        let make_meas = |tg: f64, pp: f64| BenchMeasurement {
            pp_tokens_per_sec: pp,
            tg_tokens_per_sec: tg,
            pp_samples: vec![pp, pp, pp],
            tg_samples: vec![tg, tg, tg],
            repetitions: 3,
            n_prompt: 512,
            n_gen: 128,
            warmup_discarded: true,
            elapsed_ms: 100,
            throttling_detected: false,
            build_number: Some(13091),
            build_commit: None,
            backends: Some("Vulkan".to_owned()),
        };

        let mut fast_cfg = suggest_config(
            &hw,
            Some(&model),
            OptimizationGoal::Fast,
            None,
            "127.0.0.1",
            8080,
        )
        .config;
        fast_cfg.threads = Some(6);
        fast_cfg.batch_size = Some(2048);
        fast_cfg.ubatch_size = Some(512);
        fast_cfg.flash_attn = Some(FlashAttnMode::On);
        fast_cfg.cache_type_k = Some(KvCacheType::F16);
        fast_cfg.cache_type_v = Some(KvCacheType::F16);
        let fast_meas = make_meas(20.4, 126.5);

        // Case 1: Lightweight was NOT directly measured (only t=3 with b=2048, ub=512 ran;
        // plus a noisy t=5 trial with +0.5% pp that must not flip LongContext).
        let mut t3_large_batch = fast_cfg.clone();
        t3_large_batch.threads = Some(3);
        let mut t5_noisy = fast_cfg.clone();
        t5_noisy.threads = Some(5);
        let trials_unmeasured = vec![
            BenchTrial {
                step: TunerStep::Baseline,
                candidate_label: "Baseline".to_owned(),
                config: fast_cfg.clone(),
                measurement: Some(fast_meas.clone()),
                outcome: TrialOutcome::Baseline,
                tg_delta_percent: Some(0.0),
                pp_delta_percent: Some(0.0),
                note: None,
            },
            BenchTrial {
                step: TunerStep::Threads,
                candidate_label: "Threads: -t 3".to_owned(),
                config: t3_large_batch,
                measurement: Some(make_meas(20.4, 126.4)),
                outcome: TrialOutcome::RejectedNoise,
                tg_delta_percent: Some(0.0),
                pp_delta_percent: Some(-0.1),
                note: None,
            },
            BenchTrial {
                step: TunerStep::Threads,
                candidate_label: "Threads: -t 5".to_owned(),
                config: t5_noisy,
                measurement: Some(make_meas(20.3, 127.1)), // +0.47% pp (< 3% noise)
                outcome: TrialOutcome::RejectedNoise,
                tg_delta_percent: Some(-0.5),
                pp_delta_percent: Some(0.5),
                note: None,
            },
        ];

        let profiles_unmeasured = generate_three_profiles(
            &hw,
            &model,
            None,
            Some("13091"),
            &fast_cfg,
            &fast_meas,
            &trials_unmeasured,
        );
        let fast_p = profiles_unmeasured
            .iter()
            .find(|p| p.profile.goal == OptimizationGoal::Fast)
            .expect("fast");
        let lc_p = profiles_unmeasured
            .iter()
            .find(|p| p.profile.goal == OptimizationGoal::LongContext)
            .expect("long_context");
        let light_p = profiles_unmeasured
            .iter()
            .find(|p| p.profile.goal == OptimizationGoal::Lightweight)
            .expect("lightweight");

        assert!(!fast_p.estimated_only);
        assert!(!fast_p.profile.bench_result.as_ref().unwrap().is_estimated);

        // LongContext must NOT flip to noisy t=5 (<3% pp gain), and must be marked estimated.
        assert_eq!(lc_p.profile.config.threads, Some(6));
        assert!(lc_p.estimated_only);
        let lc_br = lc_p.profile.bench_result.as_ref().expect("lc bench result");
        assert!(lc_br.is_estimated);
        assert!(
            (lc_br.tg_tokens_per_sec - fast_meas.tg_tokens_per_sec).abs() > 0.1,
            "estimated LongContext (q8_0 KV) must not copy Fast's raw measured speed"
        );

        // Lightweight was NOT measured with b=512, ub=256 -> estimated_only & scaled pp/tg.
        assert!(light_p.estimated_only);
        let light_br = light_p
            .profile
            .bench_result
            .as_ref()
            .expect("light bench result");
        assert!(light_br.is_estimated);
        assert!(
            light_br.pp_tokens_per_sec < 120.0,
            "unmeasured Lightweight (b=512, ub=256) must estimate lower pp instead of copying 126.4, got {}",
            light_br.pp_tokens_per_sec
        );

        // Case 2: Lightweight WAS directly measured (exact signature match in trials) -> [measured]!
        let exact_light_cfg = light_p.profile.config.clone();
        let exact_light_meas = make_meas(17.2, 98.5);
        let mut trials_measured = trials_unmeasured;
        trials_measured.push(BenchTrial {
            step: TunerStep::UbatchSize,
            candidate_label: "Micro-batch size: -ub 256".to_owned(),
            config: exact_light_cfg,
            measurement: Some(exact_light_meas),
            outcome: TrialOutcome::Accepted,
            tg_delta_percent: Some(0.0),
            pp_delta_percent: Some(0.0),
            note: None,
        });

        let profiles_measured = generate_three_profiles(
            &hw,
            &model,
            None,
            Some("13091"),
            &fast_cfg,
            &fast_meas,
            &trials_measured,
        );
        let light_meas_p = profiles_measured
            .iter()
            .find(|p| p.profile.goal == OptimizationGoal::Lightweight)
            .expect("lightweight measured");
        assert!(
            !light_meas_p.estimated_only,
            "directly measured Lightweight config must have estimated_only = false"
        );
        let light_meas_br = light_meas_p
            .profile
            .bench_result
            .as_ref()
            .expect("measured light bench result");
        assert!(!light_meas_br.is_estimated);
        assert!((light_meas_br.tg_tokens_per_sec - 17.2).abs() < 1e-6);
        assert!((light_meas_br.pp_tokens_per_sec - 98.5).abs() < 1e-6);
    }

    #[test]
    fn t06_progress_reaches_exact_n_of_n_despite_skips_and_early_stop() {
        let hw = sample_hw(PowerState::Ac, Some(8));
        let model = sample_model();
        let caps = BenchCapabilities::from_help(
            REAL_BENCH_HELP_B13091,
            Some("b13091".to_owned()),
            vec!["vulkan".to_owned()],
        );
        let mut runner = MockBenchRunner::new(caps);
        runner.heuristic_best = true;
        let mut events = Vec::new();
        let input = TunerInput {
            hardware: &hw,
            model: &model,
            supported_server_flags: None,
            engine_version: Some("b13091"),
            binary_path: Path::new("llama-bench.exe"),
            options: TunerOptions::default(),
            cache_path: None,
            checkpoint_path: None,
        };
        let TunerOutcome::Completed(report) =
            run_autotune(&input, &runner, |ev| events.push(ev)).expect("run")
        else {
            panic!("expected completion");
        };

        let gen_ev = events
            .iter()
            .find(|ev| ev.phase == TunerStep::GeneratingProfiles)
            .expect("GeneratingProfiles progress event");
        let n = u32::try_from(report.trials.len()).unwrap();
        assert_eq!(gen_ev.completed_trials, n);
        assert_eq!(
            gen_ev.estimated_total_trials, n,
            "GeneratingProfiles progress must finish at exact N/N ({n}/{n}), got {}/{}",
            gen_ev.completed_trials, gen_ev.estimated_total_trials
        );
        assert!((gen_ev.percent - 100.0).abs() < 1e-6);

        let done_ev = events.last().expect("Completed event");
        assert_eq!(done_ev.phase, TunerStep::Completed);
        assert_eq!(done_ev.completed_trials, n);
        assert_eq!(done_ev.estimated_total_trials, n);
        assert_eq!(report.steps_done, Some(n));
        assert_eq!(report.steps_total, Some(n));
    }

    #[test]
    fn t07_no_op_offload_rejects_tg_regression_and_only_runs_when_ngl0_won_on_gpu() {
        let help_with_nopo = format!("{REAL_BENCH_HELP_B13091}  -nopo, --no-op-offload <0|1>\n");
        let caps_supported = BenchCapabilities::from_help(
            &help_with_nopo,
            Some("13091".to_owned()),
            vec!["vulkan".to_owned()],
        );
        assert!(caps_supported.supports_no_op_offload());
        assert!(caps_supported.no_op_offload_numeric);

        let mut cfg_nopo = EngineConfig::new("model.gguf");
        cfg_nopo.gpu_layers = Some(0);
        cfg_nopo.no_op_offload = true;
        let workload = BenchWorkload {
            n_prompt: 512,
            n_gen: 128,
            repetitions: 3,
            extended_for_throttling: false,
        };
        let args = build_llama_bench_args(
            &BenchRunParams::from_config(&cfg_nopo, &workload),
            Some(&caps_supported),
            false,
        );
        assert!(
            args.windows(2).any(|w| w == ["--no-op-offload", "1"]),
            "expected numeric --no-op-offload 1 in llama-bench args: {args:?}"
        );

        let hw = sample_hw(PowerState::Ac, Some(8));
        let model = sample_model();
        let make_meas = |tg: f64, pp: f64| BenchMeasurement {
            pp_tokens_per_sec: pp,
            tg_tokens_per_sec: tg,
            pp_samples: vec![pp],
            tg_samples: vec![tg],
            repetitions: 3,
            n_prompt: 512,
            n_gen: 128,
            warmup_discarded: true,
            elapsed_ms: 10,
            throttling_detected: false,
            build_number: Some(13091),
            build_commit: None,
            backends: Some("Vulkan".to_owned()),
        };

        struct NopoFnRunner<F> {
            caps: BenchCapabilities,
            f: F,
        }
        impl<F> BenchRunner for NopoFnRunner<F>
        where
            F: Fn(&BenchRunParams) -> BenchMeasurement,
        {
            fn capabilities(&self) -> &BenchCapabilities {
                &self.caps
            }
            fn run_bench(
                &self,
                params: &BenchRunParams,
                _rem: Duration,
            ) -> Result<BenchMeasurement, BenchFailureKind> {
                Ok((self.f)(params))
            }
            fn is_cancelled(&self) -> bool {
                false
            }
        }

        // 1. -ngl 0 wins, --no-op-offload boosts pp +15% BUT loses tg (-1%) -> MUST BE REJECTED!
        let runner_tg_drop = NopoFnRunner {
            caps: caps_supported.clone(),
            f: |p: &BenchRunParams| {
                if p.gpu_layers == Some(0) && p.no_op_offload {
                    make_meas(13.3, 95.0) // pp +18% but tg drops from 13.5 to 13.3
                } else if p.gpu_layers == Some(0) {
                    make_meas(13.5, 80.0)
                } else {
                    make_meas(11.0, 82.0)
                }
            },
        };
        let input = TunerInput {
            hardware: &hw,
            model: &model,
            supported_server_flags: None,
            engine_version: Some("13091"),
            binary_path: Path::new("llama-bench.exe"),
            options: TunerOptions::default(),
            cache_path: None,
            checkpoint_path: None,
        };
        let TunerOutcome::Completed(rep_drop) =
            run_autotune(&input, &runner_tg_drop, |_| {}).expect("tg drop run")
        else {
            panic!("expected completion");
        };
        assert_eq!(rep_drop.chosen_config.gpu_layers, Some(0));
        assert!(
            !rep_drop.chosen_config.no_op_offload,
            "must reject --no-op-offload when tg regresses even if pp improves"
        );
        assert!(
            rep_drop.trials.iter().any(|t| t.config.no_op_offload),
            "should have probed --no-op-offload after -ngl 0 won on GPU"
        );

        // 2. -ngl 29 wins (not -ngl 0) -> --no-op-offload must NOT be tested at all!
        let runner_gpu_wins = NopoFnRunner {
            caps: caps_supported,
            f: |p: &BenchRunParams| {
                if p.gpu_layers.unwrap_or(0) >= 28 {
                    make_meas(45.0, 220.0)
                } else {
                    make_meas(12.0, 80.0)
                }
            },
        };
        let TunerOutcome::Completed(rep_gpu) =
            run_autotune(&input, &runner_gpu_wins, |_| {}).expect("gpu wins run")
        else {
            panic!("expected completion");
        };
        assert!(
            !rep_gpu.trials.iter().any(|t| t.config.no_op_offload),
            "must NOT probe --no-op-offload when -ngl 0 did not win"
        );
    }

    #[test]
    fn e6_01_newer_schema_bench_cache_and_checkpoint_stay_untouched_and_legacy_preserved() {
        let dir = std::env::temp_dir().join(format!("speedia_e6_01_tuner_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create dir");

        // 1. Newer schema (v99) with unknown future fields must stay byte-for-byte intact on load & save.
        let cache_v99_path = dir.join("bench_cache_v99.json");
        let cache_v99_bytes =
            br#"{"schema":"speedia.bench_cache.v99","future_only":{"k":123},"entries":["opaque"]}"#;
        fs::write(&cache_v99_path, cache_v99_bytes).expect("write v99 cache");

        let (loaded, warn) = BenchCacheStore::load_or_quarantine(&cache_v99_path);
        assert!(loaded.entries.is_empty());
        let warn_msg = warn.expect("expected newer schema warning for bench_cache v99");
        assert!(
            warn_msg.contains("newer version") && warn_msg.contains("speedia.bench_cache.v99"),
            "unexpected newer-schema warning: {warn_msg}"
        );
        assert_eq!(
            fs::read(&cache_v99_path).expect("v99 cache must remain on disk"),
            cache_v99_bytes,
            "v99 bench_cache.json must remain byte-for-byte intact after load"
        );
        assert!(
            loaded.save_to_path(&cache_v99_path).is_err(),
            "save_to_path must refuse to overwrite a newer-schema bench_cache.json"
        );
        assert_eq!(
            fs::read(&cache_v99_path).expect("v99 cache must remain after save attempt"),
            cache_v99_bytes,
            "v99 bench_cache.json must remain byte-for-byte intact after save attempt"
        );

        // 2. Older schema (v1) must be preserved as *.v1.bak instead of destroyed on next write.
        let cache_v1_path = dir.join("bench_cache_v1.json");
        let cache_v1_bytes = br#"{"schema":"speedia.bench_cache.v1","entries":[{"id":"old"}]}"#;
        fs::write(&cache_v1_path, cache_v1_bytes).expect("write v1 cache");
        let (v1_loaded, v1_warn) = BenchCacheStore::load_or_quarantine(&cache_v1_path);
        assert!(v1_loaded.entries.is_empty());
        assert!(v1_warn.is_some());
        let v1_bak = dir.join("bench_cache_v1.json.v1.bak");
        assert!(
            v1_bak.is_file(),
            "legacy v1 cache must be backed up to *.v1.bak"
        );
        assert_eq!(fs::read(&v1_bak).expect("read v1 bak"), cache_v1_bytes);

        // 3. Invalid JSON must still be quarantined to *.corrupt.*.bak.
        let cache_bad_path = dir.join("bench_cache_bad.json");
        fs::write(&cache_bad_path, "{ not valid json").expect("write bad cache");
        let (_, bad_warn) = BenchCacheStore::load_or_quarantine(&cache_bad_path);
        assert!(bad_warn.is_some());
        assert!(!cache_bad_path.exists());
        let entries: Vec<String> = fs::read_dir(&dir)
            .expect("read dir")
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            entries
                .iter()
                .any(|n| n.starts_with("bench_cache_bad.json.corrupt.") && n.ends_with(".bak")),
            "corrupt bench_cache must be quarantined: {entries:?}"
        );

        // 4. Newer schema checkpoint (v99) stays untouched on load, save, AND remove_file.
        let cp_v99_path = dir.join("tuner_checkpoint_v99.json");
        let cp_v99_bytes = br#"{"schema":"speedia.tuner_checkpoint.v99","future":true}"#;
        fs::write(&cp_v99_path, cp_v99_bytes).expect("write v99 cp");
        let (cp_loaded, cp_warn) = TunerCheckpoint::load_or_quarantine(&cp_v99_path);
        assert!(cp_loaded.is_none());
        let cp_warn_msg = cp_warn.expect("expected newer schema warning for checkpoint v99");
        assert!(
            cp_warn_msg.contains("newer version")
                && cp_warn_msg.contains("speedia.tuner_checkpoint.v99"),
            "unexpected checkpoint newer-schema warning: {cp_warn_msg}"
        );
        assert_eq!(
            fs::read(&cp_v99_path).expect("v99 cp must stay on disk"),
            cp_v99_bytes
        );
        assert!(
            TunerCheckpoint::remove_file(&cp_v99_path).is_err(),
            "remove_file must refuse to delete a newer-schema checkpoint"
        );
        assert_eq!(
            fs::read(&cp_v99_path).expect("v99 cp must remain after remove attempt"),
            cp_v99_bytes
        );

        // 5. Legacy v1 checkpoint preserved as *.v1.bak.
        let cp_v1_path = dir.join("tuner_checkpoint_v1.json");
        let cp_v1_bytes = br#"{"schema":"speedia.tuner_checkpoint.v1"}"#;
        fs::write(&cp_v1_path, cp_v1_bytes).expect("write v1 cp");
        let (cp_v1, cp_v1_warn) = TunerCheckpoint::load_or_quarantine(&cp_v1_path);
        assert!(cp_v1.is_none());
        assert!(cp_v1_warn.is_some());
        let cp_v1_bak = dir.join("tuner_checkpoint_v1.json.v1.bak");
        assert!(
            cp_v1_bak.is_file(),
            "legacy v1 checkpoint must be backed up to *.v1.bak"
        );
        assert_eq!(fs::read(&cp_v1_bak).expect("read cp v1 bak"), cp_v1_bytes);

        let _ = fs::remove_dir_all(&dir);
    }
}
