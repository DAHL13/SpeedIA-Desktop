use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::OptimizationGoal;
use crate::bench_report::ShareableBenchConfig;
use crate::engine_config::{EngineConfig, SupportedFlags};
use crate::gguf::ModelInfo;
use crate::hardware::{HardwareFingerprint, PowerState};
use crate::planner::MemoryPlan;
use crate::profile::Profile;
use crate::restore::ProcessPriority;

use super::DEFAULT_TIME_BUDGET_SECS;
use super::cache::BenchCacheKey;
use super::checkpoint::TunerCheckpoint;
use super::parser::BenchMeasurement;

/// Phase/step of the Section 6.5 coordinate-descent autotuner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TunerStep {
    Defaults,
    Baseline,
    CommunitySeed,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed_config: Option<ShareableBenchConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed_label: Option<String>,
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
            seed_config: None,
            seed_label: None,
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
