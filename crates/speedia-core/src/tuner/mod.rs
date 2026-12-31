//! Pure autotuner core: `llama-bench` argument building & JSON parsing,
//! coordinate-descent optimization (Section 6.5), result caching, checkpointing
//! for cancel/resume, automatic 3-profile generation, and estimated alternatives.

mod cache;
mod candidates;
mod capabilities;
mod checkpoint;
mod parser;
mod profiles;
mod runner;
mod steps;
#[cfg(test)]
mod tests;
mod types;

use std::time::Duration;

pub use self::cache::{
    BenchCacheEntry, BenchCacheKey, BenchCacheStore, hydrate_builtin_profiles_from_report,
};
pub use self::candidates::{
    BenchWorkload, batch_candidates, compute_hardware_hash, gpu_layers_candidates,
    thread_candidates,
};
pub use self::capabilities::{BenchCapabilities, BenchRunParams, build_llama_bench_args};
pub use self::checkpoint::TunerCheckpoint;
pub use self::parser::{
    BenchFailureKind, BenchMeasurement, compute_median, is_oom_output, parse_llama_bench_json,
};
pub use self::profiles::{
    build_estimated_alternatives, generate_three_profiles, is_llama_defaults_config,
};
pub use self::runner::{run_autotune, run_autotune_with_io_lock};
pub use self::types::{
    BenchTrial, EstimatedAlternative, EstimatedAlternativeKind, TrialOutcome, TunedProfileEntry,
    TunerInput, TunerOptions, TunerOutcome, TunerProgressEvent, TunerReport, TunerStep,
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

/// Maximum wall-clock time allowed for a standard `(512/128, r=3)` single candidate `llama-bench`
/// trial (seconds). Longer workloads (e.g. mobile/battery or extended thermal test) scale up to
/// [`MAX_TRIAL_TIMEOUT_SECS`].
pub const DEFAULT_TRIAL_TIMEOUT_SECS: u64 = 120;

/// Hard upper bound on wall-clock time allowed for any single `llama-bench` trial (seconds),
/// even with extended thermal tests or large custom token/repetition overrides.
pub const MAX_TRIAL_TIMEOUT_SECS: u64 = 360;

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
