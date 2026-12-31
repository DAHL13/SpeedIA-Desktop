use crate::OptimizationGoal;
use crate::engine_config::{EngineConfig, FlashAttnMode, SupportedFlags};
use crate::gguf::ModelInfo;
use crate::hardware::HardwareFingerprint;
use crate::heuristics::suggest_config;
use crate::planner::{KvCacheType, PlanRequest, plan_memory, plan_memory_with_overrides};
use crate::profile::{
    BENCH_RESULT_SCHEMA_V1, BUILTIN_PROFILE_FAST_ID, BUILTIN_PROFILE_LIGHTWEIGHT_ID,
    BUILTIN_PROFILE_LONG_CONTEXT_ID, BenchResult, PROFILE_SCHEMA_V1, Profile,
};
use crate::restore::{ProcessPriority, now_unix_ms};
use crate::{CoreError, validate_schema};

use super::parser::BenchMeasurement;
use super::types::{
    BenchTrial, EstimatedAlternative, EstimatedAlternativeKind, TunedProfileEntry, TunerReport,
    TunerStep,
};
use super::{NOISE_THRESHOLD_RATIO, TUNER_REPORT_SCHEMA_V2};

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

pub(super) fn pct_delta(candidate: f64, reference: f64) -> f64 {
    if reference <= 0.0 {
        0.0
    } else {
        ((candidate - reference) / reference) * 100.0
    }
}

pub(super) fn config_summary(cfg: &EngineConfig) -> String {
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

pub(super) fn config_bench_signature(cfg: &EngineConfig) -> String {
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

pub(super) fn validate_bench_measurement(meas: &BenchMeasurement) -> Result<(), CoreError> {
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

pub(super) fn validate_tuner_report(report: &TunerReport) -> Result<(), CoreError> {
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
