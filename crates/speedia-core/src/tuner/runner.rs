use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::engine_config::EngineConfig;
use crate::heuristics::suggest_config;
use crate::planner::{KvCacheType, PlanRequest, plan_memory};
use crate::restore::now_unix_ms;
use crate::{CoreError, OptimizationGoal, format_newer_schema_notice};

use super::cache::{BenchCacheKey, BenchCacheStore};
use super::candidates::{
    BenchWorkload, batch_candidates, gpu_layers_candidates, thread_candidates,
};
use super::capabilities::{BenchCapabilities, BenchRunParams};
use super::checkpoint::TunerCheckpoint;
use super::parser::{BenchFailureKind, BenchMeasurement};
use super::profiles::{config_bench_signature, pct_delta};
use super::types::{
    BenchTrial, TrialOutcome, TunerInput, TunerOutcome, TunerProgressEvent, TunerStep,
};
use super::{
    BenchRunner, DEFAULT_TIME_BUDGET_SECS, MAX_TIME_BUDGET_SECS, MIN_TIME_BUDGET_SECS,
    NOISE_THRESHOLD_RATIO, TUNER_CHECKPOINT_SCHEMA_V2, compute_adaptive_budget_secs,
};

pub(super) fn with_optional_io_lock<R>(lock: Option<&Mutex<()>>, f: impl FnOnce() -> R) -> R {
    match lock {
        Some(m) => {
            let _guard = m.lock().unwrap_or_else(|e| e.into_inner());
            f()
        }
        None => f(),
    }
}

pub(super) struct ProgressPlan {
    pub(super) step0_remaining: u32,
    pub(super) step1_remaining: u32,
    pub(super) step2_remaining: u32,
    pub(super) step3a_remaining: u32,
    pub(super) step3b_remaining: u32,
    pub(super) step4_remaining: u32,
    pub(super) step5_remaining: u32,
}

impl ProgressPlan {
    pub(super) fn total_remaining(&self) -> u32 {
        self.step0_remaining
            .saturating_add(self.step1_remaining)
            .saturating_add(self.step2_remaining)
            .saturating_add(self.step3a_remaining)
            .saturating_add(self.step3b_remaining)
            .saturating_add(self.step4_remaining)
            .saturating_add(self.step5_remaining)
    }

    pub(super) fn planned_total(&self, completed: u32) -> u32 {
        completed.saturating_add(self.total_remaining())
    }

    pub(super) fn on_trial_completed(&mut self, step: TunerStep) {
        match step {
            TunerStep::Defaults | TunerStep::Baseline | TunerStep::CommunitySeed => {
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

    pub(super) fn clear_all(&mut self) {
        self.step0_remaining = 0;
        self.step1_remaining = 0;
        self.step2_remaining = 0;
        self.step3a_remaining = 0;
        self.step3b_remaining = 0;
        self.step4_remaining = 0;
        self.step5_remaining = 0;
    }
}

pub(super) enum RunTrialAction {
    Continue,
    BudgetExhausted,
    Cancelled,
}

#[derive(Clone, Copy)]
pub(super) enum StepCriterion {
    Tg,
    Pp,
    Kv,
    NoOpOffload,
}

pub(super) struct StepBest {
    pub(super) trial_idx: usize,
    pub(super) config: EngineConfig,
    pub(super) measurement: BenchMeasurement,
}

pub(super) struct TrialDispatchResult {
    pub(super) action: RunTrialAction,
    pub(super) failure: Option<BenchFailureKind>,
    pub(super) executed: bool,
    pub(super) improved: bool,
}

pub(super) fn evaluate_step_candidate(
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
            let no_tg_loss = cand.tg_tokens_per_sec >= step_entry.tg_tokens_per_sec;
            let eligible = no_tg_loss
                && (tg_ratio >= NOISE_THRESHOLD_RATIO || pp_ratio >= NOISE_THRESHOLD_RATIO);
            let is_noise = !eligible && no_tg_loss && (tg_ratio > 0.0 || pp_ratio > 0.0);
            (eligible, is_noise, cand.tg_tokens_per_sec)
        }
    }
}

pub(super) struct AutotuneSession<'a, 'b, F> {
    pub(super) input: &'a TunerInput<'a>,
    pub(super) runner: &'b dyn BenchRunner,
    pub(super) bench_io_lock: Option<&'b Mutex<()>>,
    pub(super) on_progress: F,
    pub(super) caps: &'b BenchCapabilities,
    pub(super) engine_ver: Option<&'a str>,
    pub(super) workload: BenchWorkload,
    pub(super) cache_key: BenchCacheKey,
    pub(super) is_adaptive_budget: bool,
    pub(super) budget_secs: Cell<u64>,
    pub(super) base_config: EngineConfig,
    pub(super) defaults_config: EngineConfig,
    pub(super) thread_cands: Vec<u32>,
    pub(super) gpu_cands: Vec<u32>,
    pub(super) supports_fa: bool,
    pub(super) kv_step_applicable: bool,
    pub(super) model_n_layers: u32,
    pub(super) resumed_from_checkpoint: bool,
    pub(super) cp: TunerCheckpoint,
    pub(super) prior_elapsed_ms: u64,
    pub(super) session_start: Instant,
    pub(super) tested_set: HashSet<String>,
    pub(super) budget_exhausted: bool,
    pub(super) budget_estimated: bool,
    pub(super) progress_plan: RefCell<ProgressPlan>,
    pub(super) defaults_meas: Option<BenchMeasurement>,
    pub(super) defaults_cfg_measured: Option<EngineConfig>,
    pub(super) baseline_config: EngineConfig,
    pub(super) baseline_meas: BenchMeasurement,
    pub(super) best_config: EngineConfig,
    pub(super) best_meas: BenchMeasurement,
    pub(super) peak_tg: f64,
    pub(super) peak_pp: f64,
}

impl<'a, 'b, F> AutotuneSession<'a, 'b, F>
where
    F: FnMut(TunerProgressEvent),
{
    pub(super) fn total_elapsed_ms(&self) -> u64 {
        self.prior_elapsed_ms.saturating_add(
            u64::try_from(self.session_start.elapsed().as_millis()).unwrap_or(u64::MAX),
        )
    }

    pub(super) fn remaining_budget(&self) -> Option<Duration> {
        let used = if self.resumed_from_checkpoint {
            self.session_start.elapsed()
        } else {
            Duration::from_millis(self.total_elapsed_ms())
        };
        Duration::from_secs(self.budget_secs.get())
            .checked_sub(used)
            .filter(|d| !d.is_zero())
    }

    pub(super) fn trial_timeout_secs(&self) -> u64 {
        self.workload.trial_timeout_secs()
    }

    pub(super) fn save_cp(&mut self) {
        self.cp.updated_at_unix_ms = now_unix_ms();
        self.cp.elapsed_ms = self.total_elapsed_ms();
        if let Some(path) = self.input.checkpoint_path.as_deref()
            && let Err(err) =
                with_optional_io_lock(self.bench_io_lock, || self.cp.save_to_path(path))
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
            if !self.cp.warnings.iter().any(|w| w == &msg) {
                self.cp.warnings.push(msg);
            }
        }
    }

    pub(super) fn emit_progress(
        &mut self,
        phase: TunerStep,
        label: String,
        last: Option<BenchTrial>,
        notice: Option<String>,
    ) {
        if last.is_some() {
            self.progress_plan.borrow_mut().on_trial_completed(phase);
        }
        let completed = u32::try_from(self.cp.completed_trials.len()).unwrap_or(u32::MAX);
        let (total, remaining) = {
            let plan = self.progress_plan.borrow();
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
        let elapsed_secs = self.total_elapsed_ms() / 1000;
        let budget_secs = self.budget_secs.get();
        let baseline_tg = self
            .cp
            .defaults_measurement
            .as_ref()
            .or(self.cp.baseline_measurement.as_ref())
            .map(|m| m.tg_tokens_per_sec);
        let best_tg = self
            .cp
            .current_best_measurement
            .as_ref()
            .map(|m| m.tg_tokens_per_sec);
        let best_pp = self
            .cp
            .current_best_measurement
            .as_ref()
            .map(|m| m.pp_tokens_per_sec);
        let resumed_from_checkpoint = self.resumed_from_checkpoint;
        (self.on_progress)(TunerProgressEvent {
            phase,
            completed_trials: completed,
            estimated_total_trials: total,
            percent: pct,
            elapsed_secs,
            budget_secs,
            current_candidate_label: label,
            baseline_tg,
            best_tg,
            best_pp,
            last_trial: last,
            resumed_from_checkpoint,
            notice,
        });
    }

    pub(super) fn maybe_estimate_budget(
        &mut self,
        meas: &BenchMeasurement,
        wall_ms: u64,
    ) -> Option<String> {
        if self.budget_estimated {
            return None;
        }
        self.budget_estimated = true;
        let single_trial_ms = if meas.elapsed_ms > 0 {
            meas.elapsed_ms
        } else {
            wall_ms
        };
        if single_trial_ms == 0 {
            return None;
        }
        let completed = u32::try_from(self.cp.completed_trials.len()).unwrap_or(0);
        let est_total_trials = self
            .progress_plan
            .borrow()
            .planned_total(completed)
            .saturating_sub(1)
            .max(completed);
        let trial_secs = (single_trial_ms as f64) / 1000.0;
        let est_total_secs = (trial_secs * f64::from(est_total_trials)).ceil() as u64;
        let prev_budget = self.budget_secs.get();
        if self.is_adaptive_budget {
            let adapted = compute_adaptive_budget_secs(est_total_secs);
            if adapted > prev_budget {
                self.budget_secs.set(adapted);
                self.cp.options.time_budget_secs = adapted;
            }
        }
        let active_budget = self.budget_secs.get();
        if est_total_secs > active_budget {
            let suggested = (((est_total_secs as f64) * 1.2).ceil() as u64)
                .clamp(MIN_TIME_BUDGET_SECS, MAX_TIME_BUDGET_SECS);
            let msg = format!(
                "Estimated run time (~{est_total_secs}s for {est_total_trials} steps at ~{trial_secs:.1}s/step) exceeds the {active_budget}s time budget; consider passing --budget-secs {suggested}."
            );
            self.cp.warnings.push(msg.clone());
            Some(msg)
        } else if active_budget > prev_budget {
            let msg = format!(
                "Estimated run time (~{est_total_secs}s for {est_total_trials} steps at ~{trial_secs:.1}s/step); adapted default time budget from {prev_budget}s to {active_budget}s."
            );
            self.cp.warnings.push(msg.clone());
            Some(msg)
        } else {
            None
        }
    }

    pub(super) fn commit_step_best(&mut self, step_best: Option<StepBest>) {
        if let Some(winner) = step_best {
            self.best_config = winner.config;
            self.best_meas = winner.measurement;
            self.peak_tg = self.peak_tg.max(self.best_meas.tg_tokens_per_sec);
            self.peak_pp = self.peak_pp.max(self.best_meas.pp_tokens_per_sec);
            self.cp.current_best_config = Some(self.best_config.clone());
            self.cp.current_best_measurement = Some(self.best_meas.clone());
        }
    }

    pub(super) fn sync_baseline_state(&mut self) -> Result<(), CoreError> {
        let defaults_meas = self.cp.defaults_measurement.clone();
        let defaults_cfg_measured = self.cp.defaults_config.clone();
        let baseline_config = self
            .cp
            .baseline_config
            .clone()
            .or_else(|| defaults_cfg_measured.clone())
            .ok_or_else(|| CoreError::Validation("missing baseline config".to_owned()))?;
        let baseline_meas = self
            .cp
            .baseline_measurement
            .clone()
            .or_else(|| defaults_meas.clone())
            .ok_or_else(|| CoreError::Validation("missing baseline measurement".to_owned()))?;
        let best_config = self
            .cp
            .current_best_config
            .clone()
            .unwrap_or_else(|| baseline_config.clone());
        let best_meas = self
            .cp
            .current_best_measurement
            .clone()
            .unwrap_or_else(|| baseline_meas.clone());
        let (peak_tg, peak_pp) = self
            .cp
            .completed_trials
            .iter()
            .filter(|t| matches!(t.outcome, TrialOutcome::Baseline | TrialOutcome::Accepted))
            .filter_map(|t| t.measurement.as_ref())
            .fold(
                (best_meas.tg_tokens_per_sec, best_meas.pp_tokens_per_sec),
                |(tg, pp), m| (tg.max(m.tg_tokens_per_sec), pp.max(m.pp_tokens_per_sec)),
            );
        self.defaults_meas = defaults_meas;
        self.defaults_cfg_measured = defaults_cfg_measured;
        self.baseline_config = baseline_config;
        self.baseline_meas = baseline_meas;
        self.best_config = best_config;
        self.best_meas = best_meas;
        self.peak_tg = peak_tg;
        self.peak_pp = peak_pp;
        Ok(())
    }

    pub(super) fn try_candidate(
        &mut self,
        step: TunerStep,
        label: String,
        candidate: EngineConfig,
        criterion: StepCriterion,
        step_entry_meas: &BenchMeasurement,
        step_best: &mut Option<StepBest>,
    ) -> TrialDispatchResult {
        if self.runner.is_cancelled() {
            self.save_cp();
            return TrialDispatchResult {
                action: RunTrialAction::Cancelled,
                failure: None,
                executed: false,
                improved: false,
            };
        }
        let sig = config_bench_signature(&candidate);
        if self.tested_set.contains(&sig) {
            return TrialDispatchResult {
                action: RunTrialAction::Continue,
                failure: None,
                executed: false,
                improved: false,
            };
        }
        let Some(rem) = self.remaining_budget() else {
            return TrialDispatchResult {
                action: RunTrialAction::BudgetExhausted,
                failure: None,
                executed: false,
                improved: false,
            };
        };

        self.emit_progress(step, label.clone(), None, None);
        let params = BenchRunParams::from_config_with_layers(
            &candidate,
            &self.workload,
            Some(self.model_n_layers),
        );
        let trial_timeout_secs = self.trial_timeout_secs();
        let trial_budget = rem.min(Duration::from_secs(trial_timeout_secs));
        match self.runner.run_bench(&params, trial_budget) {
            Ok(meas) => {
                self.tested_set.insert(sig.clone());
                self.cp.tested_signatures.push(sig);
                let tg_delta = pct_delta(meas.tg_tokens_per_sec, step_entry_meas.tg_tokens_per_sec);
                let pp_delta = pct_delta(meas.pp_tokens_per_sec, step_entry_meas.pp_tokens_per_sec);
                let (eligible, is_noise, score) = evaluate_step_candidate(
                    criterion,
                    &meas,
                    step_entry_meas,
                    self.peak_tg,
                    self.peak_pp,
                );

                let prev_best_score = step_best.as_ref().map(|b| match criterion {
                    StepCriterion::Pp => b.measurement.pp_tokens_per_sec,
                    StepCriterion::Tg | StepCriterion::Kv | StepCriterion::NoOpOffload => {
                        b.measurement.tg_tokens_per_sec
                    }
                });

                let outcome = if eligible && prev_best_score.is_none_or(|prev| score > prev) {
                    if let Some(prev) = step_best.as_ref()
                        && let Some(prev_trial) = self.cp.completed_trials.get_mut(prev.trial_idx)
                    {
                        prev_trial.outcome = TrialOutcome::RejectedSlower;
                    }
                    let trial_idx = self.cp.completed_trials.len();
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
                self.cp.completed_trials.push(trial.clone());
                self.save_cp();
                self.emit_progress(step, label, Some(trial), None);
                TrialDispatchResult {
                    action: RunTrialAction::Continue,
                    failure: None,
                    executed: true,
                    improved,
                }
            }
            Err(BenchFailureKind::Cancelled) => {
                self.save_cp();
                TrialDispatchResult {
                    action: RunTrialAction::Cancelled,
                    failure: Some(BenchFailureKind::Cancelled),
                    executed: false,
                    improved: false,
                }
            }
            Err(BenchFailureKind::Timeout) => {
                if self.remaining_budget().is_none() {
                    self.save_cp();
                    TrialDispatchResult {
                        action: RunTrialAction::BudgetExhausted,
                        failure: Some(BenchFailureKind::Timeout),
                        executed: false,
                        improved: false,
                    }
                } else {
                    self.tested_set.insert(sig.clone());
                    self.cp.tested_signatures.push(sig);
                    let detail = format!(
                        "Candidate '{label}' exceeded the {trial_timeout_secs}s per-trial timeout; skipped."
                    );
                    self.cp.warnings.push(detail.clone());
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
                    self.cp.completed_trials.push(trial.clone());
                    self.save_cp();
                    self.emit_progress(step, label, Some(trial), None);
                    TrialDispatchResult {
                        action: RunTrialAction::Continue,
                        failure: Some(BenchFailureKind::Timeout),
                        executed: true,
                        improved: false,
                    }
                }
            }
            Err(BenchFailureKind::OutOfMemory { detail }) => {
                self.tested_set.insert(sig.clone());
                self.cp.tested_signatures.push(sig);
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
                self.cp.completed_trials.push(trial.clone());
                self.save_cp();
                self.emit_progress(step, label, Some(trial), None);
                TrialDispatchResult {
                    action: RunTrialAction::Continue,
                    failure: Some(BenchFailureKind::OutOfMemory { detail }),
                    executed: true,
                    improved: false,
                }
            }
            Err(err) => {
                self.tested_set.insert(sig.clone());
                self.cp.tested_signatures.push(sig);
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
                self.cp.completed_trials.push(trial.clone());
                self.save_cp();
                self.emit_progress(step, label, Some(trial), None);
                TrialDispatchResult {
                    action: RunTrialAction::Continue,
                    failure: Some(err),
                    executed: true,
                    improved: false,
                }
            }
        }
    }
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
        && input.options.seed_config.is_none()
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
    let cp = if let Some(mut loaded) = loaded_cp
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
        && loaded.options.seed_config == input.options.seed_config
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
            seed_attempted: false,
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
    let tested_set: HashSet<String> = cp.tested_signatures.iter().cloned().collect();
    let progress_plan = RefCell::new(ProgressPlan {
        step0_remaining: u32::from(!cp.defaults_attempted)
            + u32::from(cp.baseline_measurement.is_none())
            + u32::from(input.options.seed_config.is_some() && !cp.seed_attempted),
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
    let placeholder_meas = BenchMeasurement {
        pp_tokens_per_sec: 0.0,
        tg_tokens_per_sec: 0.0,
        pp_samples: Vec::new(),
        tg_samples: Vec::new(),
        repetitions: 0,
        n_prompt: 0,
        n_gen: 0,
        warmup_discarded: false,
        elapsed_ms: 0,
        throttling_detected: false,
        build_number: None,
        build_commit: None,
        backends: None,
    };
    let placeholder_cfg = defaults_config.clone();

    let mut session = AutotuneSession {
        input,
        runner,
        bench_io_lock,
        on_progress,
        caps,
        engine_ver,
        workload,
        cache_key,
        is_adaptive_budget,
        budget_secs,
        base_config,
        defaults_config,
        thread_cands,
        gpu_cands,
        supports_fa,
        kv_step_applicable,
        model_n_layers: input.model.metadata.n_layer,
        resumed_from_checkpoint,
        cp,
        prior_elapsed_ms,
        session_start,
        tested_set,
        budget_exhausted: false,
        budget_estimated: resumed_from_checkpoint,
        progress_plan,
        defaults_meas: None,
        defaults_cfg_measured: None,
        baseline_config: placeholder_cfg.clone(),
        baseline_meas: placeholder_meas.clone(),
        best_config: placeholder_cfg,
        best_meas: placeholder_meas,
        peak_tg: 0.0,
        peak_pp: 0.0,
    };

    if let Some(early) = session.run_step_defaults()? {
        return Ok(early);
    }
    if let Some(early) = session.run_step_baseline()? {
        return Ok(early);
    }
    if let Some(early) = session.run_step_community_seed()? {
        return Ok(early);
    }
    session.sync_baseline_state()?;
    if let Some(early) = session.run_step_threads()? {
        return Ok(early);
    }
    if let Some(early) = session.run_step_gpu_layers()? {
        return Ok(early);
    }
    if let Some(early) = session.run_step_batch()? {
        return Ok(early);
    }
    if let Some(early) = session.run_step_flash_attn()? {
        return Ok(early);
    }
    if let Some(early) = session.run_step_kv_cache()? {
        return Ok(early);
    }
    session.finalize_report()
}
