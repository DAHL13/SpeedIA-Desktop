use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use speedia_core::OptimizationGoal;
use speedia_core::tuner::{BenchCacheKey, TunerCheckpoint, TunerProgressEvent, TunerReport};
use speedia_engine::EngineManager;
use tauri::Emitter;

use crate::state::lock_unpoisoned;
use crate::web_panel::WebPanelController;

/// Lifecycle state of the background Stage 5 autotuner session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TunerStateKind {
    Idle,
    Running,
    Completed,
    Cancelled,
    Failed,
}

/// User options passed when invoking `start_autotune`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct TunerStartOptions {
    pub time_budget_secs: Option<u64>,
    pub time_budget_explicit: Option<bool>,
    pub allow_kv_quality_loss: Option<bool>,
    pub force_rerun: Option<bool>,
    pub resume: Option<bool>,
    pub extended_thermal_test: Option<bool>,
    #[serde(default)]
    pub seed_config: Option<speedia_core::bench_report::ShareableBenchConfig>,
    #[serde(default)]
    pub seed_label: Option<String>,
}

/// Subset of saved checkpoint options exposed to the UI so Resume reflects and locks them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TunerCheckpointOptions {
    pub goal: OptimizationGoal,
    pub time_budget_secs: u64,
    pub allow_kv_quality_loss: bool,
    pub extended_thermal_test: bool,
}

/// Summary of an interrupted checkpoint on disk for UI resume prompts.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TunerCheckpointSummary {
    pub model_path: String,
    pub completed_trials: u32,
    pub elapsed_secs: u64,
    pub best_tg_tps: Option<f64>,
    pub best_pp_tps: Option<f64>,
    pub compatible: bool,
    pub options: TunerCheckpointOptions,
}

pub(crate) fn summarize_tuner_checkpoint(
    cp: &TunerCheckpoint,
    compatible: bool,
) -> TunerCheckpointSummary {
    TunerCheckpointSummary {
        model_path: cp.model_path.clone(),
        completed_trials: u32::try_from(cp.completed_trials.len()).unwrap_or(0),
        elapsed_secs: cp.elapsed_ms / 1000,
        best_tg_tps: cp
            .current_best_measurement
            .as_ref()
            .map(|m| m.tg_tokens_per_sec),
        best_pp_tps: cp
            .current_best_measurement
            .as_ref()
            .map(|m| m.pp_tokens_per_sec),
        compatible,
        options: TunerCheckpointOptions {
            goal: cp.options.goal,
            time_budget_secs: cp.options.time_budget_secs,
            allow_kv_quality_loss: cp.options.allow_kv_quality_loss,
            extended_thermal_test: cp.options.extended_thermal_test,
        },
    }
}

pub(crate) fn paths_refer_to_same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    matches!(
        (std::fs::canonicalize(a), std::fs::canonicalize(b)),
        (Ok(ca), Ok(cb)) if ca == cb
    )
}

pub(crate) fn checkpoint_matches_runtime_env(
    cp: &TunerCheckpoint,
    base_key: &BenchCacheKey,
    bench_binary_path: Option<&Path>,
) -> bool {
    let Some(bench_bin) = bench_binary_path else {
        return false;
    };
    if !paths_refer_to_same_file(Path::new(&cp.binary_path), bench_bin) {
        return false;
    }
    let mut cp_key = base_key.clone();
    cp_key.allow_kv_quality_loss = cp.options.allow_kv_quality_loss;
    cp.cache_key.matches_environment(&cp_key)
}

/// Complete autotuner state snapshot returned by IPC commands and emitted on updates.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TunerRuntimeSnapshot {
    pub state: TunerStateKind,
    pub model_path: Option<String>,
    pub goal: Option<OptimizationGoal>,
    pub progress: Option<TunerProgressEvent>,
    pub report: Option<TunerReport>,
    pub cached_report_available: bool,
    pub checkpoint: Option<TunerCheckpointSummary>,
    pub error: Option<String>,
}

impl Default for TunerRuntimeSnapshot {
    fn default() -> Self {
        Self {
            state: TunerStateKind::Idle,
            model_path: None,
            goal: None,
            progress: None,
            report: None,
            cached_report_available: false,
            checkpoint: None,
            error: None,
        }
    }
}

/// Thread-safe coordinator guarding the single active autotuning run and its cancel signal.
pub struct TunerController {
    pub(crate) snapshot: Mutex<TunerRuntimeSnapshot>,
    pub(crate) cancel_flag: Mutex<Option<Arc<AtomicBool>>>,
    pub(crate) completion: Arc<(Mutex<bool>, Condvar)>,
    pub(crate) worker_handle: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Default for TunerController {
    fn default() -> Self {
        Self::new()
    }
}

impl TunerController {
    pub fn new() -> Self {
        Self {
            snapshot: Mutex::new(TunerRuntimeSnapshot::default()),
            cancel_flag: Mutex::new(None),
            completion: Arc::new((Mutex::new(true), Condvar::new())),
            worker_handle: Mutex::new(None),
        }
    }

    pub fn snapshot(&self) -> TunerRuntimeSnapshot {
        lock_unpoisoned(&self.snapshot).clone()
    }

    pub fn is_running(&self) -> bool {
        lock_unpoisoned(&self.snapshot).state == TunerStateKind::Running
    }

    pub fn cancel(&self) {
        if let Some(flag) = lock_unpoisoned(&self.cancel_flag).as_ref() {
            flag.store(true, Ordering::SeqCst);
        }
    }

    pub(crate) fn mark_worker_started(&self) {
        let (done_lock, _) = &*self.completion;
        *lock_unpoisoned(done_lock) = false;
    }

    pub(crate) fn mark_worker_finished(&self) {
        let (done_lock, cvar) = &*self.completion;
        *lock_unpoisoned(done_lock) = true;
        cvar.notify_all();
    }

    pub(crate) fn store_worker_handle(&self, handle: std::thread::JoinHandle<()>) {
        let prev = lock_unpoisoned(&self.worker_handle).replace(handle);
        if let Some(old) = prev
            && old.is_finished()
        {
            let _ = old.join();
        }
    }

    /// Waits up to `timeout` for any running autotuner thread to finish (e.g., after `cancel()`)
    /// so it can terminate `llama-bench` and persist `tuner_checkpoint.json` cleanly before exit.
    pub fn join_with_timeout(&self, timeout: Duration) {
        let (done_lock, cvar) = &*self.completion;
        let deadline = Instant::now() + timeout;
        let mut done = lock_unpoisoned(done_lock);
        while !*done {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            if remaining.is_zero() {
                break;
            }
            let (guard, wait_res) = cvar
                .wait_timeout(done, remaining)
                .unwrap_or_else(|e| e.into_inner());
            done = guard;
            if wait_res.timed_out() {
                break;
            }
        }
        let finished = *done;
        drop(done);

        if finished {
            let handle = lock_unpoisoned(&self.worker_handle).take();
            if let Some(h) = handle {
                let _ = h.join();
            }
        }
    }
}

/// RAII guard ensuring an unwinding panic inside the autotune worker thread never leaves
/// [`TunerController`] permanently stuck in [`TunerStateKind::Running`].
pub(crate) struct TunerRunGuard {
    pub(crate) tuner: Arc<TunerController>,
    pub(crate) web_panel: Arc<WebPanelController>,
    pub(crate) manager: Arc<EngineManager>,
    pub(crate) app_handle: Option<tauri::AppHandle>,
    pub(crate) model_path: Option<String>,
    pub(crate) goal: Option<OptimizationGoal>,
    pub(crate) disarmed: bool,
}

impl TunerRunGuard {
    pub(crate) fn new(
        tuner: Arc<TunerController>,
        web_panel: Arc<WebPanelController>,
        manager: Arc<EngineManager>,
        app_handle: Option<tauri::AppHandle>,
        model_path: Option<String>,
        goal: Option<OptimizationGoal>,
    ) -> Self {
        Self {
            tuner,
            web_panel,
            manager,
            app_handle,
            model_path,
            goal,
            disarmed: false,
        }
    }

    pub(crate) fn disarm(&mut self) {
        self.disarmed = true;
    }
}

impl Drop for TunerRunGuard {
    fn drop(&mut self) {
        if !self.disarmed {
            *lock_unpoisoned(&self.tuner.cancel_flag) = None;
            let failed = {
                let mut snap = lock_unpoisoned(&self.tuner.snapshot);
                if snap.state == TunerStateKind::Running {
                    *snap = TunerRuntimeSnapshot {
                        state: TunerStateKind::Failed,
                        model_path: self.model_path.clone(),
                        goal: self.goal,
                        progress: snap.progress.clone(),
                        report: None,
                        cached_report_available: false,
                        checkpoint: None,
                        error: Some(
                            "Optimization worker terminated unexpectedly; you can retry or resume."
                                .to_owned(),
                        ),
                    };
                    Some(snap.clone())
                } else {
                    None
                }
            };
            if let (Some(app), Some(snap)) = (&self.app_handle, failed) {
                let _ = app.emit("tuner://finished", &snap);
            }
            self.web_panel
                .broadcast_engine_status(&self.manager.snapshot());
        }
        self.tuner.mark_worker_finished();
    }
}
