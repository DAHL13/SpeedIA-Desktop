use std::time::{Duration, Instant};

use crate::catalog::ParamCatalog;
use crate::engine_config::FlashAttnMode;
use crate::planner::KvCacheType;
use crate::tuner::{MAX_CONSECUTIVE_NON_IMPROVING, NOISE_THRESHOLD_RATIO, TUNER_REPORT_SCHEMA_V2};
use crate::{CoreError, OptimizationGoal, format_newer_schema_notice};

use super::cache::BenchCacheStore;
use super::candidates::batch_candidates;
use super::capabilities::BenchRunParams;
use super::checkpoint::TunerCheckpoint;
use super::parser::BenchFailureKind;
use super::profiles::{
    build_estimated_alternatives, config_bench_signature, config_summary, generate_three_profiles,
    pct_delta,
};
use super::runner::{
    AutotuneSession, RunTrialAction, StepBest, StepCriterion, evaluate_step_candidate,
    with_optional_io_lock,
};
use super::types::{
    BenchTrial, TrialOutcome, TunerOutcome, TunerProgressEvent, TunerReport, TunerStep,
};

impl<'a, 'b, F> AutotuneSession<'a, 'b, F>
where
    F: FnMut(TunerProgressEvent),
{
    pub(super) fn run_step_defaults(&mut self) -> Result<Option<TunerOutcome>, CoreError> {
        // Step 0a: llama.cpp defaults (D10 primary comparison baseline — no tuning flags)
        if !self.cp.defaults_attempted {
            if self.runner.is_cancelled() {
                self.save_cp();
                return Ok(Some(TunerOutcome::Cancelled {
                    checkpoint: Box::new(self.cp.clone()),
                }));
            }
            let Some(rem) = self.remaining_budget() else {
                return Err(CoreError::Validation(
                    "autotuner time budget exhausted before llama.cpp defaults measurement"
                        .to_owned(),
                ));
            };
            let label = "llama.cpp defaults".to_owned();
            self.emit_progress(TunerStep::Defaults, label.clone(), None, None);

            let sig = config_bench_signature(&self.defaults_config);
            let params = BenchRunParams::from_config_with_layers(
                &self.defaults_config,
                &self.workload,
                Some(self.input.model.metadata.n_layer),
            );
            let trial_timeout_secs = self.trial_timeout_secs();
            let trial_budget = rem.min(Duration::from_secs(trial_timeout_secs));
            let trial_started = Instant::now();
            match self.runner.run_bench(&params, trial_budget) {
                Ok(meas) => {
                    let wall_ms = u64::try_from(trial_started.elapsed().as_millis()).unwrap_or(0);
                    self.tested_set.insert(sig.clone());
                    self.cp.tested_signatures.push(sig);
                    let trial = BenchTrial {
                        step: TunerStep::Defaults,
                        candidate_label: label.clone(),
                        config: self.defaults_config.clone(),
                        measurement: Some(meas.clone()),
                        outcome: TrialOutcome::Baseline,
                        tg_delta_percent: Some(0.0),
                        pp_delta_percent: Some(0.0),
                        note: None,
                    };
                    self.cp.defaults_attempted = true;
                    self.cp.defaults_config = Some(self.defaults_config.clone());
                    self.cp.defaults_measurement = Some(meas.clone());
                    self.cp.current_best_config = Some(self.defaults_config.clone());
                    self.cp.current_best_measurement = Some(meas.clone());
                    self.cp.completed_trials.push(trial.clone());
                    let budget_notice = self.maybe_estimate_budget(&meas, wall_ms);
                    self.save_cp();
                    self.emit_progress(TunerStep::Defaults, label, Some(trial), budget_notice);
                }
                Err(BenchFailureKind::Cancelled) => {
                    self.save_cp();
                    return Ok(Some(TunerOutcome::Cancelled {
                        checkpoint: Box::new(self.cp.clone()),
                    }));
                }
                Err(BenchFailureKind::OutOfMemory { detail }) => {
                    self.tested_set.insert(sig.clone());
                    self.cp.tested_signatures.push(sig);
                    let trial = BenchTrial {
                        step: TunerStep::Defaults,
                        candidate_label: label.clone(),
                        config: self.defaults_config.clone(),
                        measurement: None,
                        outcome: TrialOutcome::OutOfMemory,
                        tg_delta_percent: None,
                        pp_delta_percent: None,
                        note: Some(detail),
                    };
                    self.cp.defaults_attempted = true;
                    self.cp.warnings.push(
                    "llama.cpp defaults ran out of memory; falling back to SpeedIA heuristic baseline."
                        .to_owned(),
                );
                    self.cp.completed_trials.push(trial.clone());
                    self.save_cp();
                    self.emit_progress(TunerStep::Defaults, label, Some(trial), None);
                }
                Err(BenchFailureKind::Timeout) => {
                    if self.remaining_budget().is_none() {
                        self.save_cp();
                        return Err(CoreError::Validation(format!(
                            "autotuner timed out during llama.cpp defaults benchmark ({trial_timeout_secs}s per-trial limit)"
                        )));
                    }
                    self.tested_set.insert(sig.clone());
                    self.cp.tested_signatures.push(sig);
                    let detail = format!(
                        "Candidate '{label}' exceeded the {trial_timeout_secs}s per-trial timeout; skipped."
                    );
                    self.cp.warnings.push(detail.clone());
                    let trial = BenchTrial {
                        step: TunerStep::Defaults,
                        candidate_label: label.clone(),
                        config: self.defaults_config.clone(),
                        measurement: None,
                        outcome: TrialOutcome::Failed,
                        tg_delta_percent: None,
                        pp_delta_percent: None,
                        note: Some(detail),
                    };
                    self.cp.defaults_attempted = true;
                    self.cp.completed_trials.push(trial.clone());
                    self.save_cp();
                    self.emit_progress(TunerStep::Defaults, label, Some(trial), None);
                }
                Err(err) => {
                    self.save_cp();
                    return Err(CoreError::Validation(err.to_string()));
                }
            }
        }
        Ok(None)
    }

    fn finish_step0_baseline(&mut self) {
        if self.input.options.seed_config.is_none() || self.cp.seed_attempted {
            self.cp.current_step_index = 1;
            self.progress_plan.borrow_mut().step0_remaining = 0;
        } else {
            self.cp.current_step_index = 0;
            self.progress_plan.borrow_mut().step0_remaining = 1;
        }
    }

    fn finish_step0_seed(&mut self) {
        self.cp.seed_attempted = true;
        self.cp.current_step_index = 1;
        self.progress_plan.borrow_mut().step0_remaining = 0;
    }

    pub(super) fn run_step_baseline(&mut self) -> Result<Option<TunerOutcome>, CoreError> {
        // Step 0b: SpeedIA 6.6 heuristic baseline
        if self.cp.baseline_measurement.is_none() && !self.budget_exhausted {
            let mut candidate = self.base_config.clone();
            loop {
                if self.runner.is_cancelled() {
                    self.save_cp();
                    return Ok(Some(TunerOutcome::Cancelled {
                        checkpoint: Box::new(self.cp.clone()),
                    }));
                }
                let sig = config_bench_signature(&candidate);
                if self.tested_set.contains(&sig)
                    && let Some(dm) = self.cp.defaults_measurement.clone()
                {
                    self.cp.baseline_config = Some(candidate.clone());
                    self.cp.baseline_measurement = Some(dm);
                    self.cp.last_ok_ngl = candidate.gpu_layers;
                    self.finish_step0_baseline();
                    self.save_cp();
                    break;
                }
                let Some(rem) = self.remaining_budget() else {
                    if self.cp.defaults_measurement.is_some() {
                        self.budget_exhausted = true;
                        self.save_cp();
                        break;
                    }
                    return Err(CoreError::Validation(
                        "autotuner time budget exhausted before baseline measurement".to_owned(),
                    ));
                };
                let label = format!("Baseline ({})", config_summary(&candidate));
                self.emit_progress(TunerStep::Baseline, label.clone(), None, None);

                let params = BenchRunParams::from_config_with_layers(
                    &candidate,
                    &self.workload,
                    Some(self.input.model.metadata.n_layer),
                );
                let trial_timeout_secs = self.trial_timeout_secs();
                let trial_budget = rem.min(Duration::from_secs(trial_timeout_secs));
                let trial_started = Instant::now();
                match self.runner.run_bench(&params, trial_budget) {
                    Ok(meas) => {
                        let wall_ms =
                            u64::try_from(trial_started.elapsed().as_millis()).unwrap_or(0);
                        self.tested_set.insert(sig.clone());
                        self.cp.tested_signatures.push(sig);
                        let (outcome, tg_delta, pp_delta) =
                            if let Some(ref dm) = self.cp.defaults_measurement {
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
                                    if self.input.options.goal == OptimizationGoal::LongContext {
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
                                    self.cp.current_best_config = Some(candidate.clone());
                                    self.cp.current_best_measurement = Some(meas.clone());
                                    (TrialOutcome::Accepted, tg_d, pp_d)
                                } else if noise_tg || noise_pp {
                                    (TrialOutcome::RejectedNoise, tg_d, pp_d)
                                } else {
                                    (TrialOutcome::RejectedSlower, tg_d, pp_d)
                                }
                            } else {
                                self.cp.current_best_config = Some(candidate.clone());
                                self.cp.current_best_measurement = Some(meas.clone());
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
                        self.cp.baseline_config = Some(candidate.clone());
                        self.cp.baseline_measurement = Some(meas.clone());
                        self.cp.last_ok_ngl = candidate.gpu_layers;
                        self.finish_step0_baseline();
                        self.cp.completed_trials.push(trial.clone());
                        let budget_notice = self.maybe_estimate_budget(&meas, wall_ms);
                        self.save_cp();
                        self.emit_progress(TunerStep::Baseline, label, Some(trial), budget_notice);
                        break;
                    }
                    Err(BenchFailureKind::Cancelled) => {
                        self.save_cp();
                        return Ok(Some(TunerOutcome::Cancelled {
                            checkpoint: Box::new(self.cp.clone()),
                        }));
                    }
                    Err(BenchFailureKind::OutOfMemory { detail }) => {
                        self.tested_set.insert(sig.clone());
                        self.cp.tested_signatures.push(sig);
                        self.cp.completed_trials.push(BenchTrial {
                            step: TunerStep::Baseline,
                            candidate_label: label,
                            config: candidate.clone(),
                            measurement: None,
                            outcome: TrialOutcome::OutOfMemory,
                            tg_delta_percent: None,
                            pp_delta_percent: None,
                            note: Some(detail.clone()),
                        });
                        let has_gpu_backend = self
                            .caps
                            .backends
                            .iter()
                            .any(|b| !b.eq_ignore_ascii_case("cpu"))
                            || self.input.hardware.gpus.iter().any(|g| {
                                g.backend
                                    .as_option()
                                    .is_some_and(|b| !b.eq_ignore_ascii_case("cpu"))
                            })
                            || self.input.hardware.best_integrated_gpu().is_some();
                        if let Some(ngl) = candidate.gpu_layers.filter(|&n| n > 0) {
                            self.cp.oom_ngl_ceiling =
                                Some(self.cp.oom_ngl_ceiling.map_or(ngl, |prev| prev.min(ngl)));
                            let next_ngl = if ngl > 1 { ngl / 2 } else { 0 };
                            candidate.gpu_layers = Some(next_ngl);
                            self.cp.warnings.push(format!(
                            "Baseline OOM with -ngl {ngl}; retrying baseline with -ngl {next_ngl}."
                        ));
                            self.save_cp();
                            continue;
                        } else if candidate.gpu_layers.is_none() && has_gpu_backend {
                            candidate.gpu_layers = Some(0);
                            self.cp.warnings.push(
                            "Baseline OOM with default GPU offload; retrying baseline with -ngl 0."
                                .to_owned(),
                        );
                            self.save_cp();
                            continue;
                        } else if candidate.cache_type_k.is_none_or(|k| k == KvCacheType::F16)
                            && self.caps.supports_kv_cache_type()
                        {
                            candidate.cache_type_k = Some(KvCacheType::Q8_0);
                            candidate.cache_type_v = Some(KvCacheType::Q8_0);
                            self.cp.warnings.push(
                                "Baseline OOM with f16 KV cache; retrying with q8_0 KV cache."
                                    .to_owned(),
                            );
                            self.save_cp();
                            continue;
                        } else if self.cp.defaults_measurement.is_some() {
                            self.cp.warnings.push(format!(
                            "SpeedIA heuristic baseline ran out of memory ({detail}); continuing from llama.cpp defaults."
                        ));
                            self.finish_step0_baseline();
                            self.save_cp();
                            break;
                        } else {
                            self.save_cp();
                            return Err(CoreError::Validation(format!(
                                "model could not fit in memory during baseline benchmark: {detail}"
                            )));
                        }
                    }
                    Err(BenchFailureKind::Timeout) => {
                        if self.cp.defaults_measurement.is_some() {
                            if self.remaining_budget().is_none() {
                                self.budget_exhausted = true;
                                self.save_cp();
                                break;
                            }
                            self.tested_set.insert(sig.clone());
                            self.cp.tested_signatures.push(sig);
                            let detail = format!(
                                "SpeedIA heuristic baseline exceeded the {trial_timeout_secs}s per-trial timeout; continuing from llama.cpp defaults."
                            );
                            self.cp.warnings.push(detail.clone());
                            let trial = BenchTrial {
                                step: TunerStep::Baseline,
                                candidate_label: label.clone(),
                                config: candidate.clone(),
                                measurement: None,
                                outcome: TrialOutcome::Failed,
                                tg_delta_percent: None,
                                pp_delta_percent: None,
                                note: Some(detail),
                            };
                            self.cp.completed_trials.push(trial.clone());
                            self.finish_step0_baseline();
                            self.save_cp();
                            self.emit_progress(TunerStep::Baseline, label, Some(trial), None);
                            break;
                        }
                        self.save_cp();
                        return Err(CoreError::Validation(format!(
                            "autotuner timed out during baseline benchmark ({trial_timeout_secs}s per-trial limit)"
                        )));
                    }
                    Err(err) => {
                        self.save_cp();
                        return Err(CoreError::Validation(err.to_string()));
                    }
                }
            }
        }
        Ok(None)
    }

    pub(super) fn run_step_community_seed(&mut self) -> Result<Option<TunerOutcome>, CoreError> {
        if self.cp.seed_attempted || self.budget_exhausted {
            return Ok(None);
        }
        let Some(seed) = self.input.options.seed_config.clone() else {
            return Ok(None);
        };

        let resolved = match seed.resolve_for_local_model(
            self.input.hardware,
            self.input.model,
            self.input.supported_server_flags,
            &self.caps.backends,
            &self.input.options.host,
            self.input.options.port,
        ) {
            Ok(res) => res,
            Err(err) => {
                let warn = format!("Ignored invalid imported community config: {err}.");
                if !self.cp.warnings.iter().any(|w| w == &warn) {
                    self.cp.warnings.push(warn);
                }
                self.finish_step0_seed();
                self.save_cp();
                return Ok(None);
            }
        };

        for adj in resolved.adjustments {
            if !self.cp.warnings.iter().any(|w| w == &adj) {
                self.cp.warnings.push(adj);
            }
        }

        let candidate = resolved.config;
        let sig = config_bench_signature(&candidate);
        if self.tested_set.contains(&sig) {
            let warn = "Imported community config matches an already-measured baseline; skipping duplicate benchmark trial.".to_owned();
            if !self.cp.warnings.iter().any(|w| w == &warn) {
                self.cp.warnings.push(warn);
            }
            self.finish_step0_seed();
            self.save_cp();
            return Ok(None);
        }

        if self.runner.is_cancelled() {
            self.save_cp();
            return Ok(Some(TunerOutcome::Cancelled {
                checkpoint: Box::new(self.cp.clone()),
            }));
        }

        let Some(rem) = self.remaining_budget() else {
            self.budget_exhausted = true;
            self.cp.seed_attempted = true;
            self.save_cp();
            return Ok(None);
        };

        let label = match self
            .input
            .options
            .seed_label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !crate::has_control_or_bidi(s))
        {
            Some(seed_label) => format!(
                "Imported community config ({seed_label}: {})",
                config_summary(&candidate)
            ),
            None => format!("Imported community config ({})", config_summary(&candidate)),
        };

        self.emit_progress(TunerStep::CommunitySeed, label.clone(), None, None);
        let params = BenchRunParams::from_config_with_layers(
            &candidate,
            &self.workload,
            Some(self.input.model.metadata.n_layer),
        );
        let trial_timeout_secs = self.trial_timeout_secs();
        let trial_budget = rem.min(Duration::from_secs(trial_timeout_secs));
        match self.runner.run_bench(&params, trial_budget) {
            Ok(meas) => {
                self.tested_set.insert(sig.clone());
                self.cp.tested_signatures.push(sig);
                let ref_meas = self
                    .cp
                    .current_best_measurement
                    .clone()
                    .or_else(|| self.cp.baseline_measurement.clone())
                    .or_else(|| self.cp.defaults_measurement.clone());
                let (outcome, tg_delta, pp_delta, note) = if let Some(ref reference) = ref_meas {
                    let (peak_tg, peak_pp) = self
                        .cp
                        .completed_trials
                        .iter()
                        .filter(|t| {
                            matches!(t.outcome, TrialOutcome::Baseline | TrialOutcome::Accepted)
                        })
                        .filter_map(|t| t.measurement.as_ref())
                        .fold(
                            (reference.tg_tokens_per_sec, reference.pp_tokens_per_sec),
                            |(tg, pp), m| {
                                (tg.max(m.tg_tokens_per_sec), pp.max(m.pp_tokens_per_sec))
                            },
                        );
                    let tg_d = pct_delta(meas.tg_tokens_per_sec, reference.tg_tokens_per_sec);
                    let pp_d = pct_delta(meas.pp_tokens_per_sec, reference.pp_tokens_per_sec);
                    let (elig_tg, noise_tg, _) = evaluate_step_candidate(
                        StepCriterion::Tg,
                        &meas,
                        reference,
                        peak_tg,
                        peak_pp,
                    );
                    let (elig_pp, noise_pp, _) =
                        if self.input.options.goal == OptimizationGoal::LongContext {
                            evaluate_step_candidate(
                                StepCriterion::Pp,
                                &meas,
                                reference,
                                peak_tg,
                                peak_pp,
                            )
                        } else {
                            (false, false, 0.0)
                        };
                    if elig_tg || elig_pp {
                        self.cp.current_best_config = Some(candidate.clone());
                        self.cp.current_best_measurement = Some(meas.clone());
                        if let Some(ngl) = candidate.gpu_layers {
                            self.cp.last_ok_ngl = Some(ngl);
                        }
                        (
                            TrialOutcome::Accepted,
                            Some(tg_d),
                            Some(pp_d),
                            Some(
                                "Adopted imported community config as starting point for coordinate descent."
                                    .to_owned(),
                            ),
                        )
                    } else if noise_tg || noise_pp {
                        let msg = "Imported community config did not beat local baseline beyond the 3% noise threshold; continuing from local baseline.".to_owned();
                        self.cp.warnings.push(msg.clone());
                        (
                            TrialOutcome::RejectedNoise,
                            Some(tg_d),
                            Some(pp_d),
                            Some(msg),
                        )
                    } else {
                        let msg = "Imported community config was slower than local baseline; continuing from local baseline.".to_owned();
                        self.cp.warnings.push(msg.clone());
                        (
                            TrialOutcome::RejectedSlower,
                            Some(tg_d),
                            Some(pp_d),
                            Some(msg),
                        )
                    }
                } else {
                    self.cp.current_best_config = Some(candidate.clone());
                    self.cp.current_best_measurement = Some(meas.clone());
                    if let Some(ngl) = candidate.gpu_layers {
                        self.cp.last_ok_ngl = Some(ngl);
                    }
                    (
                        TrialOutcome::Accepted,
                        Some(0.0),
                        Some(0.0),
                        Some(
                            "Adopted imported community config as starting point for coordinate descent."
                                .to_owned(),
                        ),
                    )
                };
                let trial = BenchTrial {
                    step: TunerStep::CommunitySeed,
                    candidate_label: label.clone(),
                    config: candidate,
                    measurement: Some(meas),
                    outcome,
                    tg_delta_percent: tg_delta,
                    pp_delta_percent: pp_delta,
                    note,
                };
                self.cp.completed_trials.push(trial.clone());
                self.finish_step0_seed();
                self.save_cp();
                self.emit_progress(TunerStep::CommunitySeed, label, Some(trial), None);
            }
            Err(BenchFailureKind::Cancelled) => {
                self.save_cp();
                return Ok(Some(TunerOutcome::Cancelled {
                    checkpoint: Box::new(self.cp.clone()),
                }));
            }
            Err(BenchFailureKind::OutOfMemory { detail }) => {
                self.tested_set.insert(sig.clone());
                self.cp.tested_signatures.push(sig);
                if let Some(ngl) = candidate.gpu_layers.filter(|&n| n > 0) {
                    self.cp.oom_ngl_ceiling =
                        Some(self.cp.oom_ngl_ceiling.map_or(ngl, |prev| prev.min(ngl)));
                }
                let warn = format!(
                    "Imported community config ran out of memory ({detail}); continuing from local baseline."
                );
                self.cp.warnings.push(warn);
                let trial = BenchTrial {
                    step: TunerStep::CommunitySeed,
                    candidate_label: label.clone(),
                    config: candidate,
                    measurement: None,
                    outcome: TrialOutcome::OutOfMemory,
                    tg_delta_percent: None,
                    pp_delta_percent: None,
                    note: Some(detail),
                };
                self.cp.completed_trials.push(trial.clone());
                self.finish_step0_seed();
                self.save_cp();
                self.emit_progress(TunerStep::CommunitySeed, label, Some(trial), None);
            }
            Err(BenchFailureKind::Timeout) => {
                if self.remaining_budget().is_none() {
                    self.budget_exhausted = true;
                    self.cp.seed_attempted = true;
                    self.save_cp();
                    return Ok(None);
                }
                self.tested_set.insert(sig.clone());
                self.cp.tested_signatures.push(sig);
                let detail = format!(
                    "Imported community config exceeded the {trial_timeout_secs}s per-trial timeout; continuing from local baseline."
                );
                self.cp.warnings.push(detail.clone());
                let trial = BenchTrial {
                    step: TunerStep::CommunitySeed,
                    candidate_label: label.clone(),
                    config: candidate,
                    measurement: None,
                    outcome: TrialOutcome::Failed,
                    tg_delta_percent: None,
                    pp_delta_percent: None,
                    note: Some(detail),
                };
                self.cp.completed_trials.push(trial.clone());
                self.finish_step0_seed();
                self.save_cp();
                self.emit_progress(TunerStep::CommunitySeed, label, Some(trial), None);
            }
            Err(other) => {
                self.tested_set.insert(sig.clone());
                self.cp.tested_signatures.push(sig);
                let detail = other.to_string();
                let warn = format!(
                    "Imported community config failed to benchmark ({detail}); continuing from local baseline."
                );
                self.cp.warnings.push(warn);
                let trial = BenchTrial {
                    step: TunerStep::CommunitySeed,
                    candidate_label: label.clone(),
                    config: candidate,
                    measurement: None,
                    outcome: TrialOutcome::Failed,
                    tg_delta_percent: None,
                    pp_delta_percent: None,
                    note: Some(detail),
                };
                self.cp.completed_trials.push(trial.clone());
                self.finish_step0_seed();
                self.save_cp();
                self.emit_progress(TunerStep::CommunitySeed, label, Some(trial), None);
            }
        }
        Ok(None)
    }

    pub(super) fn run_step_threads(&mut self) -> Result<Option<TunerOutcome>, CoreError> {
        // Step 1: Threads (up to 3 focused candidates; early-stop after 2 consecutive non-improving)
        if self.cp.current_step_index <= 1 && !self.budget_exhausted {
            let step_entry_config = self.best_config.clone();
            let step_entry_meas = self.best_meas.clone();
            let mut step_best: Option<StepBest> = None;
            let mut consecutive_non_improving = 0_u32;
            let mut step1_cands = self.thread_cands.clone();
            // When llama.cpp defaults won Step 0 (threads=None, which llama.cpp defaults to physical
            // cores), probe the distinct thread counts (half-phys, logical) before re-testing the
            // heuristic physical count so early-stopping does not spend a slot on the implicit default.
            if step_entry_config.threads.is_none()
                && let Some(heur_t) = self.base_config.threads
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
                    !self.tested_set.contains(&config_bench_signature(&cand))
                })
                .count();
            self.progress_plan.borrow_mut().step1_remaining =
                u32::try_from(step1_runnable).unwrap_or(0);
            for t in step1_cands {
                let mut cand = step_entry_config.clone();
                cand.threads = Some(t);
                let res = self.try_candidate(
                    TunerStep::Threads,
                    format!("Threads: -t {t}"),
                    cand,
                    StepCriterion::Tg,
                    &step_entry_meas,
                    &mut step_best,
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
                        self.budget_exhausted = true;
                        break;
                    }
                    RunTrialAction::Cancelled => {
                        self.commit_step_best(step_best);
                        self.save_cp();
                        return Ok(Some(TunerOutcome::Cancelled {
                            checkpoint: Box::new(self.cp.clone()),
                        }));
                    }
                }
            }
            self.commit_step_best(step_best);
            if !self.budget_exhausted {
                self.cp.current_step_index = 2;
                self.progress_plan.borrow_mut().step1_remaining = 0;
            }
            self.save_cp();
        }
        Ok(None)
    }

    pub(super) fn run_step_gpu_layers(&mut self) -> Result<Option<TunerOutcome>, CoreError> {
        // Step 2: GPU Layers (0, half, max_fitting) with persisted last_ok_ngl, OOM ceiling & bisection
        if self.cp.current_step_index <= 2 && !self.budget_exhausted {
            let step_entry_config = self.best_config.clone();
            let step_entry_meas = self.best_meas.clone();
            let mut step_best: Option<StepBest> = None;
            let mut last_ok_ngl = self
                .cp
                .last_ok_ngl
                .unwrap_or_else(|| step_entry_config.gpu_layers.unwrap_or(0));

            let mut step2_cands = self.gpu_cands.clone();
            if let Some(ceil) = self.cp.oom_ngl_ceiling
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
                    if self.cp.oom_ngl_ceiling.is_some_and(|ceil| ngl >= ceil) {
                        return false;
                    }
                    let mut cand = step_entry_config.clone();
                    cand.gpu_layers = Some(ngl);
                    !self.tested_set.contains(&config_bench_signature(&cand))
                })
                .count();
            self.progress_plan.borrow_mut().step2_remaining =
                u32::try_from(step2_runnable).unwrap_or(0);

            for ngl in step2_cands {
                if self.cp.oom_ngl_ceiling.is_some_and(|ceil| ngl >= ceil) {
                    continue;
                }
                let mut cand = step_entry_config.clone();
                cand.gpu_layers = Some(ngl);
                let res = self.try_candidate(
                    TunerStep::GpuLayers,
                    format!("GPU layers: -ngl {ngl}"),
                    cand,
                    StepCriterion::Tg,
                    &step_entry_meas,
                    &mut step_best,
                );
                match res.action {
                    RunTrialAction::Continue => {
                        if let Some(BenchFailureKind::OutOfMemory { .. }) = res.failure {
                            self.cp.oom_ngl_ceiling =
                                Some(self.cp.oom_ngl_ceiling.map_or(ngl, |prev| prev.min(ngl)));
                            self.cp.warnings.push(format!(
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
                                let b_res = self.try_candidate(
                                    TunerStep::GpuLayers,
                                    format!("GPU layers backoff: -ngl {mid}"),
                                    backoff,
                                    StepCriterion::Tg,
                                    &step_entry_meas,
                                    &mut step_best,
                                );
                                match b_res.action {
                                    RunTrialAction::Continue => {
                                        if let Some(BenchFailureKind::OutOfMemory { .. }) =
                                            b_res.failure
                                        {
                                            self.cp.oom_ngl_ceiling = Some(
                                                self.cp
                                                    .oom_ngl_ceiling
                                                    .map_or(mid, |prev| prev.min(mid)),
                                            );
                                            hi = mid;
                                        } else if b_res.failure.is_none() {
                                            last_ok_ngl = last_ok_ngl.max(mid);
                                            self.cp.last_ok_ngl = Some(last_ok_ngl);
                                            break;
                                        } else {
                                            break;
                                        }
                                    }
                                    RunTrialAction::BudgetExhausted => {
                                        self.budget_exhausted = true;
                                        break;
                                    }
                                    RunTrialAction::Cancelled => {
                                        self.commit_step_best(step_best);
                                        self.save_cp();
                                        return Ok(Some(TunerOutcome::Cancelled {
                                            checkpoint: Box::new(self.cp.clone()),
                                        }));
                                    }
                                }
                            }
                            if self.budget_exhausted {
                                break;
                            }
                        } else if res.failure.is_none() && res.executed {
                            last_ok_ngl = last_ok_ngl.max(ngl);
                            self.cp.last_ok_ngl = Some(last_ok_ngl);
                        }
                    }
                    RunTrialAction::BudgetExhausted => {
                        self.budget_exhausted = true;
                        break;
                    }
                    RunTrialAction::Cancelled => {
                        self.commit_step_best(step_best);
                        self.save_cp();
                        return Ok(Some(TunerOutcome::Cancelled {
                            checkpoint: Box::new(self.cp.clone()),
                        }));
                    }
                }
            }
            self.commit_step_best(step_best);

            // Step 2b (T-07): When -ngl 0 won on a GPU backend, probe catalog param `no_op_offload`
            // to see whether disabling host-to-GPU op offloading improves tg or pp >= 3% without losing tg.
            let has_gpu_backend = self
                .caps
                .backends
                .iter()
                .any(|b| !b.eq_ignore_ascii_case("cpu"))
                || self.input.hardware.gpus.iter().any(|g| {
                    g.backend
                        .as_option()
                        .is_some_and(|b| !b.eq_ignore_ascii_case("cpu"))
                })
                || self.input.hardware.best_integrated_gpu().is_some();
            if !self.budget_exhausted
                && has_gpu_backend
                && self.best_config.gpu_layers == Some(0)
                && !self.best_config.no_op_offload
                && let Some(no_op_spec) = ParamCatalog::default_catalog().get("no_op_offload")
            {
                let server_supports_no_op = self
                    .input
                    .supported_server_flags
                    .is_none_or(|sf| no_op_spec.aliases.iter().any(|alias| sf.supports(alias)));
                if self.caps.supports_no_op_offload() && server_supports_no_op {
                    let mut cand = self.best_config.clone();
                    cand.no_op_offload = true;
                    if !self.tested_set.contains(&config_bench_signature(&cand)) {
                        self.progress_plan.borrow_mut().step2_remaining = 1;
                        let nopo_entry_meas = self.best_meas.clone();
                        let mut nopo_best: Option<StepBest> = None;
                        let res = self.try_candidate(
                            TunerStep::GpuLayers,
                            format!("Host op offload: {}", no_op_spec.flag),
                            cand,
                            StepCriterion::NoOpOffload,
                            &nopo_entry_meas,
                            &mut nopo_best,
                        );
                        self.commit_step_best(nopo_best);
                        match res.action {
                            RunTrialAction::Continue => {}
                            RunTrialAction::BudgetExhausted => {
                                self.budget_exhausted = true;
                            }
                            RunTrialAction::Cancelled => {
                                self.save_cp();
                                return Ok(Some(TunerOutcome::Cancelled {
                                    checkpoint: Box::new(self.cp.clone()),
                                }));
                            }
                        }
                    }
                } else {
                    let warn = format!(
                        "Skipped {} candidate after -ngl 0 because this llama.cpp build does not advertise it.",
                        no_op_spec.flag
                    );
                    if !self.cp.warnings.iter().any(|w| w == &warn) {
                        self.cp.warnings.push(warn);
                    }
                }
            }

            if !self.budget_exhausted {
                self.cp.current_step_index = 3;
                self.progress_plan.borrow_mut().step2_remaining = 0;
            }
            self.save_cp();
        }
        Ok(None)
    }

    pub(super) fn run_step_batch(&mut self) -> Result<Option<TunerOutcome>, CoreError> {
        // Step 3: Batch (-b) and Ubatch (-ub) with early-stop after 2 consecutive non-improving trials
        if self.cp.current_step_index <= 3 && !self.budget_exhausted {
            if !self.cp.step3_batch_done {
                let step_entry_config = self.best_config.clone();
                let step_entry_meas = self.best_meas.clone();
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
                        !self.tested_set.contains(&config_bench_signature(&cand))
                    })
                    .count();
                self.progress_plan.borrow_mut().step3a_remaining =
                    u32::try_from(step3a_runnable).unwrap_or(0);
                let mut consecutive_non_improving = 0_u32;
                for b in b_cands {
                    let mut cand = step_entry_config.clone();
                    cand.batch_size = Some(b);
                    if cand.ubatch_size.unwrap_or(512) > b {
                        cand.ubatch_size = Some(b);
                    }
                    let res = self.try_candidate(
                        TunerStep::BatchSize,
                        format!("Batch size: -b {b}"),
                        cand,
                        StepCriterion::Pp,
                        &step_entry_meas,
                        &mut step_best,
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
                            self.budget_exhausted = true;
                            break;
                        }
                        RunTrialAction::Cancelled => {
                            self.commit_step_best(step_best);
                            self.save_cp();
                            return Ok(Some(TunerOutcome::Cancelled {
                                checkpoint: Box::new(self.cp.clone()),
                            }));
                        }
                    }
                }
                self.commit_step_best(step_best);
                if !self.budget_exhausted {
                    self.cp.step3_batch_done = true;
                    self.save_cp();
                }
            }

            if !self.budget_exhausted {
                self.progress_plan.borrow_mut().step3a_remaining = 0;
                let ub_entry_config = self.best_config.clone();
                let ub_entry_meas = self.best_meas.clone();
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
                        !self.tested_set.contains(&config_bench_signature(&cand))
                    })
                    .count();
                self.progress_plan.borrow_mut().step3b_remaining =
                    u32::try_from(step3b_runnable).unwrap_or(0);
                let mut ub_non_improving = 0_u32;
                for ub in ub_cands {
                    let mut cand = ub_entry_config.clone();
                    cand.ubatch_size = Some(ub);
                    let res = self.try_candidate(
                        TunerStep::UbatchSize,
                        format!("Micro-batch size: -ub {ub}"),
                        cand,
                        StepCriterion::Pp,
                        &ub_entry_meas,
                        &mut ub_best,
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
                            self.budget_exhausted = true;
                            break;
                        }
                        RunTrialAction::Cancelled => {
                            self.commit_step_best(ub_best);
                            self.save_cp();
                            return Ok(Some(TunerOutcome::Cancelled {
                                checkpoint: Box::new(self.cp.clone()),
                            }));
                        }
                    }
                }
                self.commit_step_best(ub_best);
            }

            if !self.budget_exhausted {
                self.cp.current_step_index = 4;
                self.progress_plan.borrow_mut().step3b_remaining = 0;
            }
            self.save_cp();
        }
        Ok(None)
    }

    pub(super) fn run_step_flash_attn(&mut self) -> Result<Option<TunerOutcome>, CoreError> {
        // Step 4: Flash Attention (On vs Off)
        if self.cp.current_step_index <= 4 && !self.budget_exhausted && self.supports_fa {
            let step_entry_config = self.best_config.clone();
            let step_entry_meas = self.best_meas.clone();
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
                    !self.tested_set.contains(&config_bench_signature(&cand))
                })
                .count();
            self.progress_plan.borrow_mut().step4_remaining =
                u32::try_from(step4_runnable).unwrap_or(0);
            let fa_criterion = if self.input.options.goal == OptimizationGoal::LongContext {
                StepCriterion::Pp
            } else {
                StepCriterion::Tg
            };
            for alt_fa in fa_candidates {
                let mut cand = step_entry_config.clone();
                cand.flash_attn = Some(alt_fa);
                let res = self.try_candidate(
                    TunerStep::FlashAttn,
                    format!("Flash Attention: -fa {}", alt_fa.llama_flag_value()),
                    cand,
                    fa_criterion,
                    &step_entry_meas,
                    &mut step_best,
                );
                match res.action {
                    RunTrialAction::Continue => {}
                    RunTrialAction::BudgetExhausted => {
                        self.budget_exhausted = true;
                        break;
                    }
                    RunTrialAction::Cancelled => {
                        self.commit_step_best(step_best);
                        self.save_cp();
                        return Ok(Some(TunerOutcome::Cancelled {
                            checkpoint: Box::new(self.cp.clone()),
                        }));
                    }
                }
            }
            self.commit_step_best(step_best);
            if !self.budget_exhausted {
                self.cp.current_step_index = 5;
                self.progress_plan.borrow_mut().step4_remaining = 0;
            }
            self.save_cp();
        }
        Ok(None)
    }

    pub(super) fn run_step_kv_cache(&mut self) -> Result<Option<TunerOutcome>, CoreError> {
        // Step 5: KV Cache (f16 by default; q8_0 only if f16 didn't fit or user allowed quality trade-off)
        if self.cp.current_step_index <= 5 && !self.budget_exhausted && self.kv_step_applicable {
            let step_entry_config = self.best_config.clone();
            let step_entry_meas = self.best_meas.clone();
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
            let step5_runnable =
                u32::from(!self.tested_set.contains(&config_bench_signature(&cand)));
            self.progress_plan.borrow_mut().step5_remaining = step5_runnable;
            let res = self.try_candidate(
                TunerStep::KvCache,
                format!("KV Cache: -ctk/-ctv {}", alt_kv.llama_flag_value()),
                cand,
                StepCriterion::Kv,
                &step_entry_meas,
                &mut step_best,
            );
            self.commit_step_best(step_best);
            match res.action {
                RunTrialAction::Continue => {
                    self.cp.current_step_index = 6;
                    self.progress_plan.borrow_mut().step5_remaining = 0;
                    self.save_cp();
                }
                RunTrialAction::BudgetExhausted => {
                    self.budget_exhausted = true;
                    self.save_cp();
                }
                RunTrialAction::Cancelled => {
                    self.save_cp();
                    return Ok(Some(TunerOutcome::Cancelled {
                        checkpoint: Box::new(self.cp.clone()),
                    }));
                }
            }
        }
        Ok(None)
    }

    pub(super) fn finalize_report(mut self) -> Result<TunerOutcome, CoreError> {
        // Generate the 3 profiles & final report from measured trials.
        if !self.budget_exhausted {
            self.progress_plan.borrow_mut().clear_all();
        }
        self.emit_progress(
            TunerStep::GeneratingProfiles,
            "Generating Fast, Long Context, and Lightweight profiles".to_owned(),
            None,
            None,
        );

        let elapsed_ms = self.total_elapsed_ms();
        let power_state = self.input.hardware.power.as_option().copied();
        let throttling_detected = self
            .cp
            .completed_trials
            .iter()
            .filter_map(|t| t.measurement.as_ref())
            .any(|m| m.throttling_detected);

        let active_budget_secs = self.budget_secs.get();
        let mut warnings = self.cp.warnings.clone();
        if self.budget_exhausted {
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
        if let (Some(dc), Some(dm)) = (&self.defaults_cfg_measured, &self.defaults_meas) {
            let tg_ratio = if dm.tg_tokens_per_sec > 0.0 {
                (self.best_meas.tg_tokens_per_sec / dm.tg_tokens_per_sec) - 1.0
            } else {
                0.0
            };
            let pp_ratio = if dm.pp_tokens_per_sec > 0.0 {
                (self.best_meas.pp_tokens_per_sec / dm.pp_tokens_per_sec) - 1.0
            } else {
                0.0
            };
            let primary_regressed = match self.input.options.goal {
                OptimizationGoal::LongContext => pp_ratio < 0.0,
                OptimizationGoal::Fast | OptimizationGoal::Lightweight => tg_ratio < 0.0,
            };
            if (tg_ratio < NOISE_THRESHOLD_RATIO && pp_ratio < NOISE_THRESHOLD_RATIO)
                || primary_regressed
            {
                self.best_config = dc.clone();
                self.best_meas = dm.clone();
            }
        }

        let profiles = generate_three_profiles(
            self.input.hardware,
            self.input.model,
            self.input.supported_server_flags,
            self.engine_ver,
            &self.best_config,
            &self.best_meas,
            &self.cp.completed_trials,
        );

        let selected_profile = profiles
            .iter()
            .find(|p| p.profile.goal == self.input.options.goal)
            .or_else(|| profiles.first());
        let chosen_config = selected_profile
            .map(|p| p.profile.config.clone())
            .unwrap_or_else(|| self.best_config.clone());
        let chosen_pp_tps = selected_profile
            .and_then(|p| p.profile.bench_result.as_ref())
            .map_or(self.best_meas.pp_tokens_per_sec, |b| b.pp_tokens_per_sec);
        let chosen_tg_tps = selected_profile
            .and_then(|p| p.profile.bench_result.as_ref())
            .map_or(self.best_meas.tg_tokens_per_sec, |b| b.tg_tokens_per_sec);

        let defaults_were_already_best = self.defaults_cfg_measured.as_ref().is_some_and(|dc| {
            config_bench_signature(&self.best_config) == config_bench_signature(dc)
        });
        let heuristic_was_already_best = !defaults_were_already_best
            && config_bench_signature(&self.best_config)
                == config_bench_signature(&self.baseline_config);

        let tg_delta_vs_defaults_percent = self
            .defaults_meas
            .as_ref()
            .map(|dm| pct_delta(chosen_tg_tps, dm.tg_tokens_per_sec));
        let pp_delta_vs_defaults_percent = self
            .defaults_meas
            .as_ref()
            .map(|dm| pct_delta(chosen_pp_tps, dm.pp_tokens_per_sec));
        let tg_delta_vs_heuristic_percent =
            pct_delta(chosen_tg_tps, self.baseline_meas.tg_tokens_per_sec);
        let pp_delta_vs_heuristic_percent =
            pct_delta(chosen_pp_tps, self.baseline_meas.pp_tokens_per_sec);
        let tg_improvement_percent =
            tg_delta_vs_defaults_percent.unwrap_or(tg_delta_vs_heuristic_percent);
        let pp_improvement_percent =
            pp_delta_vs_defaults_percent.unwrap_or(pp_delta_vs_heuristic_percent);

        let alternatives = build_estimated_alternatives(
            self.input.hardware,
            self.input.model,
            &self.best_config,
            &self.best_meas,
            &self.cp.completed_trials,
            &profiles,
        );

        let steps_done = u32::try_from(self.cp.completed_trials.len()).unwrap_or(0);
        let steps_total = if self.budget_exhausted {
            self.progress_plan
                .borrow()
                .planned_total(steps_done)
                .max(steps_done)
        } else {
            steps_done
        };

        let mut report = TunerReport {
            schema: TUNER_REPORT_SCHEMA_V2.to_owned(),
            cache_key: self.cache_key.clone(),
            cache_key_digest: self.cache_key.digest(),
            from_cache: false,
            completed: !self.budget_exhausted,
            budget_exhausted: self.budget_exhausted,
            steps_done: Some(steps_done),
            steps_total: Some(steps_total),
            saved_to_cache: false,
            selected_goal: self.input.options.goal,
            model_name: self
                .input
                .model
                .metadata
                .name
                .clone()
                .unwrap_or_else(|| self.input.model.metadata.architecture.clone()),
            quantization: self.input.model.metadata.quantization.display_name(),
            engine_version: self.engine_ver.map(str::to_owned),
            power_state,
            extended_thermal_test: self.workload.extended_for_throttling,
            throttling_detected,
            elapsed_ms,
            defaults_config: self.defaults_cfg_measured.clone(),
            defaults_pp_tps: self.defaults_meas.as_ref().map(|m| m.pp_tokens_per_sec),
            defaults_tg_tps: self.defaults_meas.as_ref().map(|m| m.tg_tokens_per_sec),
            baseline_config: self.baseline_config.clone(),
            baseline_pp_tps: self.baseline_meas.pp_tokens_per_sec,
            baseline_tg_tps: self.baseline_meas.tg_tokens_per_sec,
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
            trials: self.cp.completed_trials.clone(),
            alternatives,
            warnings,
        };

        if let Some(cache_path) = self.input.cache_path.as_deref() {
            with_optional_io_lock(self.bench_io_lock, || -> Result<(), CoreError> {
                let (mut store, quarantine_warn) = BenchCacheStore::load_or_quarantine(cache_path);
                if let Some(warn) = quarantine_warn
                    && !report.warnings.iter().any(|w| w == &warn)
                {
                    report.warnings.push(warn);
                }
                let mut to_store = report.clone();
                to_store.saved_to_cache = true;
                let saved = store.upsert(self.cache_key.clone(), to_store);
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

        if !self.budget_exhausted {
            if let Some(cp_path) = self.input.checkpoint_path.as_deref() {
                with_optional_io_lock(self.bench_io_lock, || {
                    let _ = TunerCheckpoint::remove_file(cp_path);
                });
            }
        } else {
            self.save_cp();
        }

        (self.on_progress)(TunerProgressEvent {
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
            resumed_from_checkpoint: self.resumed_from_checkpoint,
            notice: None,
        });

        Ok(TunerOutcome::Completed(Box::new(report)))
    }
}
