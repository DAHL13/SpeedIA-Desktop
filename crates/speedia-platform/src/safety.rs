//! Section 6.4 system safety orchestrator: durable `restore.json` journal, reversible
//! power-plan & process-priority application, crash recovery, and global `dry-run` mode.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use speedia_core::CoreError;
use speedia_core::restore::{
    DryRunPhase, DryRunRecord, ProcessPriority, RestoreAction, RestoreEntry, RestoreJournal,
    SafetyWarning, SafetyWarningCode, SystemTuningOptions, now_unix_ms,
};
use tracing::{info, warn};

use crate::{JournalFileLock, Platform, PlatformError, PowerPlan, PowerSource};

static SESSION_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Summary of an individual restored action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoredActionSummary {
    pub kind: String,
    pub summary: String,
    pub original_plan_id: Option<String>,
    pub original_plan_name: Option<String>,
    pub pid: Option<u32>,
}

/// Outcome returned when applying OS tuning for a running engine process.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemTuningOutcome {
    pub applied_power_plan: Option<PowerPlan>,
    pub original_power_plan: Option<PowerPlan>,
    pub applied_priority: Option<ProcessPriority>,
    pub dry_run: bool,
    pub warnings: Vec<SafetyWarning>,
    pub dry_run_records: Vec<DryRunRecord>,
}

/// Outcome returned when restoring active system changes on normal engine stop.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreReport {
    pub restored_actions: Vec<RestoredActionSummary>,
    pub warnings: Vec<SafetyWarning>,
    pub dry_run: bool,
    pub dry_run_records: Vec<DryRunRecord>,
    pub remaining_entries: usize,
}

/// Outcome returned when recovering orphaned journal entries on SpeedIA startup.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryReport {
    pub found_pending_entries: bool,
    pub recovered: bool,
    pub dry_run: bool,
    pub restored_actions: Vec<RestoredActionSummary>,
    pub skipped_active_pids: Vec<u32>,
    pub warnings: Vec<SafetyWarning>,
    pub dry_run_records: Vec<DryRunRecord>,
    pub remaining_entries: usize,
    #[serde(default)]
    pub journal_error: Option<String>,
}

const fn default_true_bool() -> bool {
    true
}

/// Complete serializable snapshot of system integration & safety state for the UI and CLI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemSafetySnapshot {
    pub platform_name: String,
    pub platform_supported: bool,
    pub supports_tray: bool,
    #[serde(default = "default_true_bool")]
    pub can_elevate_process_priority: bool,
    pub active_power_plan: Option<PowerPlan>,
    pub available_power_plans: Vec<PowerPlan>,
    pub high_performance_plan_id: Option<String>,
    pub switch_power_plan: bool,
    pub switch_power_plan_on_battery: bool,
    pub process_priority: ProcessPriority,
    pub dry_run: bool,
    pub journal_path: PathBuf,
    pub pending_journal_entries: Vec<RestoreEntry>,
    #[serde(default)]
    pub journal_error: Option<String>,
    pub last_applied: Option<SystemTuningOutcome>,
    pub last_recovery: Option<RecoveryReport>,
    pub recovery_dismissed: bool,
    pub dry_run_log: Vec<DryRunRecord>,
    pub runtime_warnings: Vec<SafetyWarning>,
}

#[derive(Debug)]
struct GuardState {
    switch_power_plan: bool,
    switch_power_plan_on_battery: bool,
    process_priority: ProcessPriority,
    dry_run: bool,
    next_seq: u64,
    simulated_pending: Vec<String>,
    last_applied: Option<SystemTuningOutcome>,
    last_recovery: Option<RecoveryReport>,
    recovery_dismissed: bool,
    dry_run_log: Vec<DryRunRecord>,
    runtime_warnings: Vec<SafetyWarning>,
}

/// Thread-safe Section 6.4 coordinator ensuring every system tweak is journaled before
/// application and reliably reverted on stop, exit, or post-crash startup.
pub struct SystemGuard {
    journal_path: PathBuf,
    session_id: String,
    platform: Arc<dyn Platform>,
    state: Mutex<GuardState>,
    io_lock: Mutex<()>,
}

impl std::fmt::Debug for SystemGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SystemGuard")
            .field("journal_path", &self.journal_path)
            .field("session_id", &self.session_id)
            .field("platform", &self.platform.name())
            .finish()
    }
}

impl SystemGuard {
    /// Creates a [`SystemGuard`] writing `restore.json` to `journal_path`.
    pub fn new(journal_path: PathBuf, platform: Arc<dyn Platform>, dry_run: bool) -> Self {
        let seq = SESSION_COUNTER.fetch_add(1, Ordering::Relaxed);
        let session_id = format!("sess-{}-{}-{seq}", std::process::id(), now_unix_ms());
        let mut initial_warnings = Vec::new();
        if let Some(parent) = journal_path.parent()
            && !parent.as_os_str().is_empty()
            && let Err(err) = speedia_core::ensure_private_dir(parent)
        {
            let message = format!(
                "Could not prepare private journal directory '{}': {err}",
                parent.display()
            );
            warn!("{message}");
            initial_warnings.push(SafetyWarning {
                code: SafetyWarningCode::DirectoryPermissionsFailed,
                message,
            });
        }
        let default_priority = if platform.can_elevate_process_priority() {
            ProcessPriority::AboveNormal
        } else {
            ProcessPriority::Normal
        };
        Self {
            journal_path,
            session_id,
            platform,
            state: Mutex::new(GuardState {
                switch_power_plan: true,
                switch_power_plan_on_battery: false,
                process_priority: default_priority,
                dry_run,
                next_seq: 1,
                simulated_pending: Vec::new(),
                last_applied: None,
                last_recovery: None,
                recovery_dismissed: false,
                dry_run_log: Vec::new(),
                runtime_warnings: initial_warnings,
            }),
            io_lock: Mutex::new(()),
        }
    }

    /// Returns the filesystem path of `restore.json`.
    pub fn journal_path(&self) -> &Path {
        &self.journal_path
    }

    /// Returns the underlying [`Platform`] adapter.
    pub fn platform(&self) -> &Arc<dyn Platform> {
        &self.platform
    }

    /// Enables or disables global `dry-run` mode.
    pub fn set_dry_run(&self, enabled: bool) {
        if let Ok(mut guard) = self.state.lock() {
            if guard.dry_run != enabled {
                guard.simulated_pending.clear();
            }
            guard.dry_run = enabled;
        }
    }

    /// Returns whether global `dry-run` mode is enabled.
    pub fn is_dry_run(&self) -> bool {
        self.state.lock().map(|g| g.dry_run).unwrap_or(false)
    }

    /// Returns the applied OS power plan name when this session actively switched away from the
    /// user's original power plan in real mode (never in `dry-run`).
    pub fn active_modified_power_plan_name(&self) -> Option<String> {
        let guard = self.state.lock().ok()?;
        let outcome = guard.last_applied.as_ref()?;
        if outcome.dry_run {
            return None;
        }
        let applied = outcome.applied_power_plan.as_ref()?;
        let original = outcome.original_power_plan.as_ref()?;
        if applied.id.eq_ignore_ascii_case(&original.id) {
            return None;
        }
        Some(applied.name.clone())
    }

    /// Returns the currently configured [`SystemTuningOptions`] preferences.
    pub fn current_tuning_options(&self) -> SystemTuningOptions {
        self.state
            .lock()
            .map(|g| SystemTuningOptions {
                switch_power_plan: g.switch_power_plan,
                switch_power_plan_on_battery: g.switch_power_plan_on_battery,
                process_priority: g.process_priority,
                dry_run: g.dry_run,
            })
            .unwrap_or_default()
    }

    /// Updates persisted user preferences for system tuning and global `dry-run`.
    pub fn set_preferences(
        &self,
        switch_power_plan: bool,
        switch_power_plan_on_battery: bool,
        process_priority: ProcessPriority,
        dry_run: bool,
    ) {
        if let Ok(mut guard) = self.state.lock() {
            if guard.dry_run != dry_run {
                guard.simulated_pending.clear();
            }
            guard.switch_power_plan = switch_power_plan;
            guard.switch_power_plan_on_battery = switch_power_plan_on_battery;
            guard.process_priority = process_priority;
            guard.dry_run = dry_run;
        }
    }

    /// Records a runtime safety warning (for example `mlock` fallback) for UI/CLI visibility.
    pub fn record_runtime_warning(&self, warning: SafetyWarning) {
        if let Ok(mut guard) = self.state.lock() {
            guard.runtime_warnings.push(warning);
        }
    }

    /// Clears transient runtime warnings (e.g., when starting a fresh session).
    pub fn clear_runtime_warnings(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.runtime_warnings.clear();
        }
    }

    /// Dismisses the startup crash recovery banner in the UI.
    pub fn dismiss_recovery_notice(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.recovery_dismissed = true;
        }
    }

    /// Clears recorded `dry-run` log entries.
    pub fn clear_dry_run_log(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.dry_run_log.clear();
        }
    }

    /// Applies reversible OS changes (power plan and engine process priority) for `engine_pid`.
    ///
    /// Follows Section 6.4 strictly: writes `restore.json` before mutating the OS, or records
    /// simulated steps in `dry-run` mode without touching the OS or journal file.
    pub fn apply_for_engine(
        &self,
        engine_pid: u32,
        options: &SystemTuningOptions,
    ) -> SystemTuningOutcome {
        let _io = self.io_lock.lock();
        let global_dry_run = self.is_dry_run();
        let effective_dry_run = global_dry_run || options.dry_run;

        if let Ok(mut guard) = self.state.lock() {
            guard
                .runtime_warnings
                .retain(|w| w.code == SafetyWarningCode::DirectoryPermissionsFailed);
            if !effective_dry_run {
                guard.simulated_pending.clear();
            }
        }

        if effective_dry_run {
            return self.apply_dry_run(engine_pid, options);
        }

        let mut outcome = SystemTuningOutcome {
            dry_run: false,
            ..Default::default()
        };

        let _file_lock = match JournalFileLock::acquire(&self.journal_path) {
            Ok(lock) => lock,
            Err(err) => {
                warn!("Failed to lock restore journal before applying OS tuning: {err}");
                outcome.warnings.push(SafetyWarning {
                    code: SafetyWarningCode::PowerPlanSwitchFailed,
                    message: format!(
                        "Aborted OS tuning because restore journal lock could not be acquired: {err}"
                    ),
                });
                if let Ok(mut guard) = self.state.lock() {
                    guard.last_applied = Some(outcome.clone());
                }
                return outcome;
            }
        };

        let mut journal = match RestoreJournal::load_from_path(&self.journal_path) {
            Ok(j) => j,
            Err(err) => {
                let message = match &err {
                    CoreError::Serialization(_)
                    | CoreError::Validation(_)
                    | CoreError::InvalidSchema { .. } => {
                        if let Some(backup) =
                            speedia_core::quarantine_corrupt_file(&self.journal_path)
                        {
                            format!(
                                "Restore journal was corrupted ({err}); moved corrupt file to '{}' and skipped OS tuning for safety.",
                                backup.display()
                            )
                        } else {
                            format!(
                                "Restore journal was corrupted ({err}) and could not be quarantined; skipped OS tuning for safety."
                            )
                        }
                    }
                    _ => format!(
                        "Could not read restore journal ({err}); skipped OS tuning to avoid losing recovery state."
                    ),
                };
                warn!("{message}");
                outcome.warnings.push(SafetyWarning {
                    code: SafetyWarningCode::PowerPlanSwitchFailed,
                    message,
                });
                if let Ok(mut guard) = self.state.lock() {
                    guard.last_applied = Some(outcome.clone());
                }
                return outcome;
            }
        };

        let engine_identity = self.platform.process_identity(engine_pid);
        let engine_created_at_100ns = engine_identity.as_ref().map(|i| i.created_at_100ns);
        let engine_image_name = engine_identity.and_then(|i| i.image_name);

        // 1. Power plan switching (reversible; disabled on battery by default per D2).
        if options.switch_power_plan {
            let on_battery = matches!(self.platform.power_source(), Ok(PowerSource::Battery));
            if on_battery && !options.switch_power_plan_on_battery {
                info!("Running on battery power; skipping automatic power plan switch");
                outcome.warnings.push(SafetyWarning {
                    code: SafetyWarningCode::PowerPlanSkippedOnBattery,
                    message: "Running on battery power; skipped switching to High Performance (enable in safety settings to override).".to_owned(),
                });
            } else {
                match self.platform.active_power_plan() {
                    Ok(original_plan) => {
                        outcome.original_power_plan = Some(original_plan.clone());
                        match self.platform.high_performance_plan_id() {
                            Ok(Some(target_id)) => {
                                if target_id.eq_ignore_ascii_case(&original_plan.id) {
                                    outcome.applied_power_plan = Some(original_plan);
                                    outcome.warnings.push(SafetyWarning {
                                        code: SafetyWarningCode::PowerPlanAlreadyOptimal,
                                        message:
                                            "System is already using the high-performance power plan."
                                                .to_owned(),
                                    });
                                } else {
                                    let target_plan_name =
                                        self.platform.list_power_plans().ok().and_then(|plans| {
                                            plans
                                                .into_iter()
                                                .find(|p| p.id.eq_ignore_ascii_case(&target_id))
                                                .map(|p| p.name)
                                        });
                                    let entry_id = self.next_entry_id("power");
                                    journal.push(RestoreEntry {
                                        id: entry_id.clone(),
                                        created_at_unix_ms: now_unix_ms(),
                                        owner_pid: std::process::id(),
                                        session_id: Some(self.session_id.clone()),
                                        engine_pid: Some(engine_pid),
                                        engine_process_created_at_100ns: engine_created_at_100ns,
                                        engine_image_name: engine_image_name.clone(),
                                        action: RestoreAction::PowerPlan {
                                            original_plan_id: original_plan.id.clone(),
                                            original_plan_name: original_plan.name.clone(),
                                            target_plan_id: target_id.clone(),
                                            target_plan_name: target_plan_name.clone(),
                                        },
                                    });

                                    // Step 6.4.1: persist restore action BEFORE mutating OS.
                                    if let Err(err) = journal.save_to_path(&self.journal_path) {
                                        journal.remove_by_id(&entry_id);
                                        outcome.warnings.push(SafetyWarning {
                                            code: SafetyWarningCode::PowerPlanSwitchFailed,
                                            message: format!(
                                                "Skipped power plan change because restore journal could not be written: {err}"
                                            ),
                                        });
                                    } else {
                                        // Step 6.4.2: apply change.
                                        match self.platform.set_power_plan(&target_id) {
                                            Ok(()) => {
                                                let applied_name = target_plan_name
                                                    .unwrap_or_else(|| target_id.clone());
                                                info!(
                                                    "Switched power plan from '{}' ({}) to '{}' ({})",
                                                    original_plan.name,
                                                    original_plan.id,
                                                    applied_name,
                                                    target_id
                                                );
                                                outcome.applied_power_plan = Some(PowerPlan {
                                                    id: target_id,
                                                    name: applied_name,
                                                    degraded: false,
                                                });
                                            }
                                            Err(err) => {
                                                journal.remove_by_id(&entry_id);
                                                if let Err(rollback_err) =
                                                    journal.save_to_path(&self.journal_path)
                                                {
                                                    warn!(
                                                        "Failed to roll back restore journal entry '{entry_id}' after power plan switch error: {rollback_err}"
                                                    );
                                                    outcome.warnings.push(SafetyWarning {
                                                        code: SafetyWarningCode::PowerPlanSwitchFailed,
                                                        message: format!(
                                                            "Failed to roll back restore journal after power plan switch error: {rollback_err}"
                                                        ),
                                                    });
                                                }
                                                outcome.warnings.push(SafetyWarning {
                                                    code: SafetyWarningCode::PowerPlanSwitchFailed,
                                                    message: format!(
                                                        "Could not switch power plan: {err}"
                                                    ),
                                                });
                                            }
                                        }
                                    }
                                }
                            }
                            Ok(None) => {
                                outcome.warnings.push(SafetyWarning {
                                    code: SafetyWarningCode::PowerPlanMissing,
                                    message: "No High Performance power plan is available on this system; keeping current power plan.".to_owned(),
                                });
                            }
                            Err(PlatformError::Unsupported { .. }) => {
                                outcome.warnings.push(SafetyWarning {
                                    code: SafetyWarningCode::PowerPlanUnsupported,
                                    message:
                                        "Power plan switching is not supported on this platform."
                                            .to_owned(),
                                });
                            }
                            Err(err) => {
                                outcome.warnings.push(SafetyWarning {
                                    code: SafetyWarningCode::PowerPlanSwitchFailed,
                                    message: format!(
                                        "Could not query high-performance power plan: {err}"
                                    ),
                                });
                            }
                        }
                    }
                    Err(PlatformError::Unsupported { .. }) => {
                        outcome.warnings.push(SafetyWarning {
                            code: SafetyWarningCode::PowerPlanUnsupported,
                            message: "Power plan switching is not supported on this platform."
                                .to_owned(),
                        });
                    }
                    Err(err) => {
                        outcome.warnings.push(SafetyWarning {
                            code: SafetyWarningCode::PowerPlanSwitchFailed,
                            message: format!("Could not read active power plan: {err}"),
                        });
                    }
                }
            }
        }

        // 2. Engine process priority adjustment (reversible, never REALTIME).
        if options.process_priority != ProcessPriority::Normal {
            if !self.platform.can_elevate_process_priority() {
                outcome.warnings.push(SafetyWarning {
                    code: SafetyWarningCode::ProcessPriorityUnsupported,
                    message: "Raising process priority above Normal requires elevated permissions on this OS; keeping Normal priority (Decision D44).".to_owned(),
                });
            } else if self.journal_and_apply_priority(
                &mut journal,
                engine_pid,
                engine_created_at_100ns,
                engine_image_name.clone(),
                options.process_priority,
                &mut outcome.warnings,
            ) {
                outcome.applied_priority = Some(options.process_priority);
            }
        } else {
            outcome.applied_priority = Some(ProcessPriority::Normal);
        }

        if let Ok(mut guard) = self.state.lock() {
            guard.last_applied = Some(outcome.clone());
        }
        outcome
    }

    fn apply_dry_run(&self, engine_pid: u32, options: &SystemTuningOptions) -> SystemTuningOutcome {
        let mut records = Vec::new();
        let mut warnings = Vec::new();
        let mut simulated_pending = Vec::new();
        let mut original_plan = None;
        let mut applied_plan = None;

        if options.switch_power_plan {
            let on_battery = matches!(self.platform.power_source(), Ok(PowerSource::Battery));
            if on_battery && !options.switch_power_plan_on_battery {
                warnings.push(SafetyWarning {
                    code: SafetyWarningCode::PowerPlanSkippedOnBattery,
                    message: "Running on battery power; skipped switching to High Performance (enable in safety settings to override).".to_owned(),
                });
                records.push(DryRunRecord {
                    timestamp_unix_ms: now_unix_ms(),
                    phase: DryRunPhase::Apply,
                    description:
                        "[dry-run] Running on battery power; would skip switching power plan."
                            .to_owned(),
                });
            } else {
                match (
                    self.platform.active_power_plan(),
                    self.platform.high_performance_plan_id(),
                ) {
                    (Ok(active), Ok(Some(target_id))) => {
                        original_plan = Some(active.clone());
                        if target_id.eq_ignore_ascii_case(&active.id) {
                            applied_plan = Some(active.clone());
                            records.push(DryRunRecord {
                                timestamp_unix_ms: now_unix_ms(),
                                phase: DryRunPhase::Apply,
                                description: format!(
                                    "[dry-run] Power plan is already '{}' ({}); no change needed.",
                                    active.name, active.id
                                ),
                            });
                        } else {
                            let target_name = self
                                .platform
                                .list_power_plans()
                                .ok()
                                .and_then(|plans| {
                                    plans
                                        .into_iter()
                                        .find(|p| p.id.eq_ignore_ascii_case(&target_id))
                                        .map(|p| p.name)
                                })
                                .unwrap_or_else(|| "High performance".to_owned());
                            applied_plan = Some(PowerPlan {
                                id: target_id.clone(),
                                name: target_name.clone(),
                                degraded: false,
                            });
                            records.push(DryRunRecord {
                                timestamp_unix_ms: now_unix_ms(),
                                phase: DryRunPhase::Apply,
                                description: format!(
                                    "[dry-run] Would journal original plan '{}' ({}) and switch power plan to {} ({})",
                                    active.name, active.id, target_id, target_name
                                ),
                            });
                            simulated_pending.push(format!(
                                "Would restore power plan '{}' ({})",
                                active.name, active.id
                            ));
                        }
                    }
                    (Ok(active), Ok(None)) => {
                        original_plan = Some(active.clone());
                        warnings.push(SafetyWarning {
                            code: SafetyWarningCode::PowerPlanMissing,
                            message: "No High Performance power plan is available on this system; keeping current power plan.".to_owned(),
                        });
                        records.push(DryRunRecord {
                            timestamp_unix_ms: now_unix_ms(),
                            phase: DryRunPhase::Apply,
                            description: format!(
                                "[dry-run] High Performance power plan absent; would keep '{}' ({}).",
                                active.name, active.id
                            ),
                        });
                    }
                    (Err(PlatformError::Unsupported { .. }), _)
                    | (_, Err(PlatformError::Unsupported { .. })) => {
                        warnings.push(SafetyWarning {
                            code: SafetyWarningCode::PowerPlanUnsupported,
                            message: "Power plan switching is not supported on this platform."
                                .to_owned(),
                        });
                        records.push(DryRunRecord {
                            timestamp_unix_ms: now_unix_ms(),
                            phase: DryRunPhase::Apply,
                            description:
                                "[dry-run] Power plan switching unsupported on this platform."
                                    .to_owned(),
                        });
                    }
                    (Err(err), _) | (_, Err(err)) => {
                        records.push(DryRunRecord {
                            timestamp_unix_ms: now_unix_ms(),
                            phase: DryRunPhase::Apply,
                            description: format!("[dry-run] Could not inspect power plan: {err}"),
                        });
                    }
                }
            }
        }

        if options.process_priority != ProcessPriority::Normal {
            let target = if engine_pid == 0 {
                "the engine process".to_owned()
            } else {
                format!("PID {engine_pid}")
            };
            records.push(DryRunRecord {
                timestamp_unix_ms: now_unix_ms(),
                phase: DryRunPhase::Apply,
                description: format!(
                    "[dry-run] Would journal and set process priority of {target} to '{}'.",
                    options.process_priority
                ),
            });
            simulated_pending.push(format!("Would clear process priority entry for {target}"));
        }

        warnings.push(SafetyWarning {
            code: SafetyWarningCode::DryRunSimulated,
            message: "Dry-run mode active: simulated system changes without modifying system settings or writing restore.json.".to_owned(),
        });

        let outcome = SystemTuningOutcome {
            applied_power_plan: applied_plan,
            original_power_plan: original_plan,
            applied_priority: Some(options.process_priority),
            dry_run: true,
            warnings,
            dry_run_records: records.clone(),
        };

        if let Ok(mut guard) = self.state.lock() {
            guard.simulated_pending = simulated_pending;
            guard.dry_run_log.extend(records);
            guard.last_applied = Some(outcome.clone());
        }
        outcome
    }

    fn journal_and_apply_priority(
        &self,
        journal: &mut RestoreJournal,
        engine_pid: u32,
        engine_process_created_at_100ns: Option<u64>,
        engine_image_name: Option<String>,
        target_priority: ProcessPriority,
        warnings: &mut Vec<SafetyWarning>,
    ) -> bool {
        let original_priority = match self.platform.process_priority(engine_pid) {
            Ok(p) => p,
            Err(PlatformError::Unsupported { .. }) => {
                warnings.push(SafetyWarning {
                    code: SafetyWarningCode::ProcessPriorityUnsupported,
                    message: "Process priority adjustment is not supported on this platform."
                        .to_owned(),
                });
                return false;
            }
            Err(PlatformError::InvalidState(msg)) => {
                warn!(
                    "Skipping priority change for PID {engine_pid} because current priority class is unmanaged: {msg}"
                );
                warnings.push(SafetyWarning {
                    code: SafetyWarningCode::ProcessPriorityFailed,
                    message: format!(
                        "Skipped priority change because current process priority cannot be faithfully restored: {msg}"
                    ),
                });
                return false;
            }
            Err(_) => ProcessPriority::Normal,
        };

        let entry_id = self.next_entry_id("priority");
        journal.push(RestoreEntry {
            id: entry_id.clone(),
            created_at_unix_ms: now_unix_ms(),
            owner_pid: std::process::id(),
            session_id: Some(self.session_id.clone()),
            engine_pid: Some(engine_pid),
            engine_process_created_at_100ns,
            engine_image_name,
            action: RestoreAction::ProcessPriority {
                pid: engine_pid,
                original_priority,
                target_priority,
            },
        });

        if let Err(err) = journal.save_to_path(&self.journal_path) {
            journal.remove_by_id(&entry_id);
            warnings.push(SafetyWarning {
                code: SafetyWarningCode::ProcessPriorityFailed,
                message: format!(
                    "Skipped priority change because restore journal could not be written: {err}"
                ),
            });
            return false;
        }

        match self
            .platform
            .set_process_priority(engine_pid, target_priority)
        {
            Ok(()) => {
                info!(
                    "Adjusted engine PID {} priority from '{}' to '{}'",
                    engine_pid, original_priority, target_priority
                );
                true
            }
            Err(PlatformError::Unsupported { .. }) => {
                journal.remove_by_id(&entry_id);
                if let Err(rollback_err) = journal.save_to_path(&self.journal_path) {
                    warn!(
                        "Failed to roll back restore journal entry '{entry_id}' after unsupported priority error: {rollback_err}"
                    );
                    warnings.push(SafetyWarning {
                        code: SafetyWarningCode::ProcessPriorityFailed,
                        message: format!(
                            "Failed to roll back restore journal after priority adjustment was unsupported: {rollback_err}"
                        ),
                    });
                }
                warnings.push(SafetyWarning {
                    code: SafetyWarningCode::ProcessPriorityUnsupported,
                    message: "Process priority adjustment is not supported on this platform."
                        .to_owned(),
                });
                false
            }
            Err(err) => {
                journal.remove_by_id(&entry_id);
                if let Err(rollback_err) = journal.save_to_path(&self.journal_path) {
                    warn!(
                        "Failed to roll back restore journal entry '{entry_id}' after priority error: {rollback_err}"
                    );
                    warnings.push(SafetyWarning {
                        code: SafetyWarningCode::ProcessPriorityFailed,
                        message: format!(
                            "Failed to roll back restore journal after priority adjustment failure: {rollback_err}"
                        ),
                    });
                }
                warnings.push(SafetyWarning {
                    code: SafetyWarningCode::ProcessPriorityFailed,
                    message: format!("Could not set process priority: {err}"),
                });
                false
            }
        }
    }

    /// Updates journal `engine_pid` and reapplies priority after auto-restart or `mlock` retry.
    pub fn update_engine_process(
        &self,
        old_pid: Option<u32>,
        new_pid: u32,
        options: &SystemTuningOptions,
    ) -> Vec<SafetyWarning> {
        let _io = self.io_lock.lock();
        let effective_dry_run = self.is_dry_run() || options.dry_run;
        if effective_dry_run {
            let rec = DryRunRecord {
                timestamp_unix_ms: now_unix_ms(),
                phase: DryRunPhase::Apply,
                description: format!(
                    "[dry-run] Would update tracked engine PID to {new_pid} and set priority '{}'.",
                    options.process_priority
                ),
            };
            if let Ok(mut guard) = self.state.lock() {
                guard.dry_run_log.push(rec);
            }
            return Vec::new();
        }

        let mut warnings = Vec::new();
        let _file_lock = match JournalFileLock::acquire(&self.journal_path) {
            Ok(lock) => lock,
            Err(err) => {
                warnings.push(SafetyWarning {
                    code: SafetyWarningCode::ProcessPriorityFailed,
                    message: format!("Could not lock restore journal on respawn: {err}"),
                });
                return warnings;
            }
        };
        let mut journal = match RestoreJournal::load_from_path(&self.journal_path) {
            Ok(j) => j,
            Err(err) => {
                warnings.push(SafetyWarning {
                    code: SafetyWarningCode::ProcessPriorityFailed,
                    message: format!("Could not reload restore journal on respawn: {err}"),
                });
                return warnings;
            }
        };

        let owner_pid = std::process::id();
        let new_identity = self.platform.process_identity(new_pid);
        let new_created_at_100ns = new_identity.as_ref().map(|i| i.created_at_100ns);
        let new_image_name = new_identity.and_then(|i| i.image_name);

        if let Some(old) = old_pid {
            journal.remove_process_priority_for_owner_and_pid(owner_pid, &self.session_id, old);
        }
        journal.update_engine_process_identity_for_owner(
            owner_pid,
            &self.session_id,
            Some(new_pid),
            new_created_at_100ns,
            new_image_name.clone(),
        );
        if let Err(err) = journal.save_to_path(&self.journal_path) {
            warnings.push(SafetyWarning {
                code: SafetyWarningCode::ProcessPriorityFailed,
                message: format!("Could not save updated engine PID in restore journal: {err}"),
            });
            return warnings;
        }

        if options.process_priority != ProcessPriority::Normal {
            let _ = self.journal_and_apply_priority(
                &mut journal,
                new_pid,
                new_created_at_100ns,
                new_image_name,
                options.process_priority,
                &mut warnings,
            );
        }

        warnings
    }

    /// Restores all pending changes from `restore.json` in reverse order on normal stop/exit.
    ///
    /// Always restores any real journal entries owned by this session even if `dry_run` was
    /// toggled on after applying changes, preventing OS settings from being left altered.
    pub fn restore_all(&self) -> RestoreReport {
        let _io = self.io_lock.lock();
        let simulated = if let Ok(mut guard) = self.state.lock() {
            std::mem::take(&mut guard.simulated_pending)
        } else {
            Vec::new()
        };

        let _file_lock = match JournalFileLock::acquire(&self.journal_path) {
            Ok(lock) => lock,
            Err(err) => {
                warn!("Could not lock restore journal during restore_all: {err}");
                return RestoreReport {
                    warnings: vec![SafetyWarning {
                        code: SafetyWarningCode::PowerPlanRestoreFailed,
                        message: format!("Could not lock restore journal: {err}"),
                    }],
                    ..Default::default()
                };
            }
        };

        let mut journal = match RestoreJournal::load_from_path(&self.journal_path) {
            Ok(j) => j,
            Err(err) => {
                warn!("Could not load restore journal during restore_all: {err}");
                return RestoreReport {
                    warnings: vec![SafetyWarning {
                        code: SafetyWarningCode::PowerPlanRestoreFailed,
                        message: format!("Could not read restore journal: {err}"),
                    }],
                    ..Default::default()
                };
            }
        };

        let owner_pid = std::process::id();
        let (owned, foreign): (Vec<RestoreEntry>, Vec<RestoreEntry>) = journal
            .entries
            .drain(..)
            .partition(|entry| entry.owned_by(owner_pid, &self.session_id));

        if owned.is_empty() {
            if self.is_dry_run() && !simulated.is_empty() {
                let records: Vec<DryRunRecord> = simulated
                    .into_iter()
                    .rev()
                    .map(|desc| DryRunRecord {
                        timestamp_unix_ms: now_unix_ms(),
                        phase: DryRunPhase::Restore,
                        description: format!("[dry-run] {desc}"),
                    })
                    .collect();

                if let Ok(mut guard) = self.state.lock() {
                    guard.dry_run_log.extend(records.clone());
                    guard.last_applied = None;
                }

                return RestoreReport {
                    restored_actions: Vec::new(),
                    warnings: vec![SafetyWarning {
                        code: SafetyWarningCode::DryRunSimulated,
                        message:
                            "Dry-run mode active: simulated restoration without modifying system settings."
                                .to_owned(),
                    }],
                    dry_run: true,
                    dry_run_records: records,
                    remaining_entries: foreign.len(),
                };
            }

            if let Ok(mut guard) = self.state.lock() {
                guard.last_applied = None;
            }
            return RestoreReport {
                remaining_entries: foreign.len(),
                ..Default::default()
            };
        }

        let foreign_has_active_engine = foreign.iter().any(|entry| {
            Self::entry_liveness_pid(entry).is_some_and(|pid| {
                self.platform.is_matching_process_running(
                    pid,
                    entry.engine_process_created_at_100ns,
                    entry.engine_image_name.as_deref(),
                )
            })
        });
        let foreign_has_active_power_plan = foreign.iter().any(|entry| {
            matches!(entry.action, RestoreAction::PowerPlan { .. })
                && Self::entry_liveness_pid(entry).is_some_and(|pid| {
                    self.platform.is_matching_process_running(
                        pid,
                        entry.engine_process_created_at_100ns,
                        entry.engine_image_name.as_deref(),
                    )
                })
        });

        let mut report = RestoreReport::default();
        let mut remaining_owned = Vec::new();

        // Restore owned entries in reverse (LIFO) order so priority cleans up before power scheme reverts.
        for entry in owned.into_iter().rev() {
            match &entry.action {
                RestoreAction::ProcessPriority {
                    pid,
                    original_priority,
                    ..
                } => {
                    // Verify action.pid matches the recorded process identity (when available)
                    // and NEVER elevate priority above the process's current priority.
                    let mut priority_restore_failed = false;
                    if self.platform.is_matching_process_running(
                        *pid,
                        entry.engine_process_created_at_100ns,
                        entry.engine_image_name.as_deref(),
                    ) && let Ok(current_priority) = self.platform.process_priority(*pid)
                        && current_priority > *original_priority
                        && let Err(err) =
                            self.platform.set_process_priority(*pid, *original_priority)
                    {
                        warn!(
                            "Failed to restore process priority for PID {pid} to '{original_priority}': {err}"
                        );
                        report.warnings.push(SafetyWarning {
                            code: SafetyWarningCode::ProcessPriorityFailed,
                            message: format!(
                                "Failed to restore process priority for PID {pid} to '{original_priority}': {err}"
                            ),
                        });
                        priority_restore_failed = true;
                    }
                    if priority_restore_failed {
                        remaining_owned.push(entry);
                    } else {
                        report.restored_actions.push(RestoredActionSummary {
                            kind: "process_priority".to_owned(),
                            summary: format!(
                                "Cleared priority change for PID {pid} (original: {original_priority})"
                            ),
                            original_plan_id: None,
                            original_plan_name: None,
                            pid: Some(*pid),
                        });
                    }
                }
                RestoreAction::PowerPlan {
                    original_plan_id,
                    original_plan_name,
                    ..
                } => {
                    if foreign_has_active_engine {
                        if !foreign_has_active_power_plan {
                            // Keep our power-plan entry so the original plan can still be restored
                            // once the other live session stops.
                            remaining_owned.push(entry);
                        }
                        continue;
                    }
                    match self.platform.set_power_plan(original_plan_id) {
                        Ok(()) => {
                            info!(
                                "Restored original power plan '{}' ({})",
                                original_plan_name, original_plan_id
                            );
                            report.restored_actions.push(RestoredActionSummary {
                                kind: "power_plan".to_owned(),
                                summary: format!(
                                    "Restored power plan '{}' ({})",
                                    original_plan_name, original_plan_id
                                ),
                                original_plan_id: Some(original_plan_id.clone()),
                                original_plan_name: Some(original_plan_name.clone()),
                                pid: entry.engine_pid,
                            });
                        }
                        Err(err) => {
                            warn!(
                                "Failed to restore power plan '{}' ({}): {err}",
                                original_plan_name, original_plan_id
                            );
                            report.warnings.push(SafetyWarning {
                                code: SafetyWarningCode::PowerPlanRestoreFailed,
                                message: format!(
                                    "Failed to restore power plan '{}' ({}): {err}",
                                    original_plan_name, original_plan_id
                                ),
                            });
                            remaining_owned.push(entry);
                        }
                    }
                }
            }
        }

        remaining_owned.reverse();
        let mut combined = foreign;
        combined.extend(remaining_owned);
        journal.entries = combined;
        report.remaining_entries = journal.entries.len();

        if let Err(err) = journal.save_to_path(&self.journal_path) {
            report.warnings.push(SafetyWarning {
                code: SafetyWarningCode::PowerPlanRestoreFailed,
                message: format!("Failed to update restore journal: {err}"),
            });
        }

        if let Ok(mut guard) = self.state.lock() {
            guard.last_applied = None;
        }
        report
    }

    /// Checks `restore.json` on SpeedIA startup and reverts orphaned changes from a prior crash
    /// when the recorded engine process is no longer running (Section 6.4 step 4).
    pub fn recover_on_startup(&self) -> RecoveryReport {
        let _io = self.io_lock.lock();
        let _file_lock = match JournalFileLock::acquire(&self.journal_path) {
            Ok(lock) => lock,
            Err(err) => {
                warn!("Could not lock restore journal on startup: {err}");
                let message = format!("Could not lock restore journal: {err}");
                let report = RecoveryReport {
                    found_pending_entries: true,
                    recovered: false,
                    warnings: vec![SafetyWarning {
                        code: SafetyWarningCode::PowerPlanRestoreFailed,
                        message: message.clone(),
                    }],
                    journal_error: Some(message),
                    ..Default::default()
                };
                if let Ok(mut guard) = self.state.lock() {
                    guard.last_recovery = Some(report.clone());
                    guard.recovery_dismissed = false;
                }
                return report;
            }
        };
        let mut journal = match RestoreJournal::load_from_path(&self.journal_path) {
            Ok(j) => j,
            Err(err) => {
                warn!("Could not parse restore journal on startup: {err}");
                let message = format!("Restore journal is corrupted or unreadable: {err}");
                let report = RecoveryReport {
                    found_pending_entries: true,
                    recovered: false,
                    warnings: vec![SafetyWarning {
                        code: SafetyWarningCode::PowerPlanRestoreFailed,
                        message: message.clone(),
                    }],
                    journal_error: Some(message),
                    ..Default::default()
                };
                if let Ok(mut guard) = self.state.lock() {
                    guard.last_recovery = Some(report.clone());
                    guard.recovery_dismissed = false;
                }
                return report;
            }
        };

        if journal.is_empty() {
            let report = RecoveryReport::default();
            if let Ok(mut guard) = self.state.lock() {
                guard.last_recovery = None;
            }
            return report;
        }

        let dry_run = self.is_dry_run();
        if dry_run {
            let mut records = Vec::new();
            let mut skipped = Vec::new();
            let mut warnings = vec![SafetyWarning {
                code: SafetyWarningCode::DryRunSimulated,
                message: "Dry-run mode active: simulated startup recovery without modifying system settings or restore.json.".to_owned(),
            }];

            for entry in journal.entries.iter().rev() {
                if let Some(pid) = Self::entry_liveness_pid(entry)
                    && self.platform.is_matching_process_running(
                        pid,
                        entry.engine_process_created_at_100ns,
                        entry.engine_image_name.as_deref(),
                    )
                {
                    if !skipped.contains(&pid) {
                        skipped.push(pid);
                        warnings.push(SafetyWarning {
                            code: SafetyWarningCode::RecoverySkippedActiveEngine,
                            message: format!(
                                "Engine PID {pid} is still running; startup recovery would skip restoring its entries."
                            ),
                        });
                    }
                    records.push(DryRunRecord {
                        timestamp_unix_ms: now_unix_ms(),
                        phase: DryRunPhase::Recover,
                        description: format!(
                            "[dry-run] Engine PID {pid} is active; would preserve journal entry '{}'.",
                            entry.id
                        ),
                    });
                    continue;
                }

                let desc = match &entry.action {
                    RestoreAction::PowerPlan {
                        original_plan_id,
                        original_plan_name,
                        ..
                    } => format!(
                        "[dry-run] Would restore power plan '{}' ({original_plan_id}) after unexpected exit.",
                        original_plan_name
                    ),
                    RestoreAction::ProcessPriority { pid, .. } => format!(
                        "[dry-run] Would remove stale process priority entry for dead PID {pid}."
                    ),
                };
                records.push(DryRunRecord {
                    timestamp_unix_ms: now_unix_ms(),
                    phase: DryRunPhase::Recover,
                    description: desc,
                });
            }

            let report = RecoveryReport {
                found_pending_entries: true,
                recovered: false,
                dry_run: true,
                restored_actions: Vec::new(),
                skipped_active_pids: skipped,
                warnings,
                dry_run_records: records.clone(),
                remaining_entries: journal.entries.len(),
                journal_error: None,
            };

            if let Ok(mut guard) = self.state.lock() {
                guard.dry_run_log.extend(records);
                guard.last_recovery = Some(report.clone());
                guard.recovery_dismissed = false;
            }
            return report;
        }

        let mut report = RecoveryReport {
            found_pending_entries: true,
            ..Default::default()
        };
        let mut remaining = Vec::new();
        let any_active_engine = journal.entries.iter().any(|entry| {
            Self::entry_liveness_pid(entry).is_some_and(|pid| {
                self.platform.is_matching_process_running(
                    pid,
                    entry.engine_process_created_at_100ns,
                    entry.engine_image_name.as_deref(),
                )
            })
        });

        for entry in journal.entries.drain(..).rev() {
            if let Some(pid) = Self::entry_liveness_pid(&entry)
                && self.platform.is_matching_process_running(
                    pid,
                    entry.engine_process_created_at_100ns,
                    entry.engine_image_name.as_deref(),
                )
            {
                if !report.skipped_active_pids.contains(&pid) {
                    report.skipped_active_pids.push(pid);
                    report.warnings.push(SafetyWarning {
                        code: SafetyWarningCode::RecoverySkippedActiveEngine,
                        message: format!(
                            "Engine PID {pid} is still running; skipped automatic restoration for its pending entry."
                        ),
                    });
                }
                remaining.push(entry);
                continue;
            }

            if any_active_engine && matches!(entry.action, RestoreAction::PowerPlan { .. }) {
                remaining.push(entry);
                continue;
            }

            match &entry.action {
                RestoreAction::PowerPlan {
                    original_plan_id,
                    original_plan_name,
                    ..
                } => match self.platform.set_power_plan(original_plan_id) {
                    Ok(()) => {
                        info!(
                            "Recovered power plan '{}' ({}) after unexpected shutdown",
                            original_plan_name, original_plan_id
                        );
                        report.restored_actions.push(RestoredActionSummary {
                            kind: "power_plan".to_owned(),
                            summary: format!(
                                "Restored power plan '{}' ({}) after unexpected shutdown",
                                original_plan_name, original_plan_id
                            ),
                            original_plan_id: Some(original_plan_id.clone()),
                            original_plan_name: Some(original_plan_name.clone()),
                            pid: entry.engine_pid,
                        });
                    }
                    Err(err) => {
                        warn!(
                            "Failed to recover power plan '{}' ({}): {err}",
                            original_plan_name, original_plan_id
                        );
                        report.warnings.push(SafetyWarning {
                            code: SafetyWarningCode::PowerPlanRestoreFailed,
                            message: format!(
                                "Could not restore power plan '{}' ({}): {err}",
                                original_plan_name, original_plan_id
                            ),
                        });
                        remaining.push(entry);
                    }
                },
                RestoreAction::ProcessPriority { pid, .. } => {
                    report.restored_actions.push(RestoredActionSummary {
                        kind: "process_priority".to_owned(),
                        summary: format!("Cleaned up stale process priority entry for PID {pid}"),
                        original_plan_id: None,
                        original_plan_name: None,
                        pid: Some(*pid),
                    });
                }
            }
        }

        remaining.reverse();
        journal.entries = remaining;
        report.remaining_entries = journal.entries.len();
        report.recovered = !report.restored_actions.is_empty() && report.remaining_entries == 0;

        if let Err(err) = journal.save_to_path(&self.journal_path) {
            let message = format!("Failed to persist updated restore journal: {err}");
            report.recovered = false;
            report.journal_error = Some(message.clone());
            report.warnings.push(SafetyWarning {
                code: SafetyWarningCode::PowerPlanRestoreFailed,
                message,
            });
        }

        if let Ok(mut guard) = self.state.lock() {
            guard.last_recovery = Some(report.clone());
            guard.recovery_dismissed = false;
        }
        report
    }

    /// Returns a point-in-time [`SystemSafetySnapshot`] for UI and CLI rendering.
    pub fn snapshot(&self) -> SystemSafetySnapshot {
        let active_power_plan = self.platform.active_power_plan().ok();
        let available_power_plans = self.platform.list_power_plans().unwrap_or_default();
        let high_performance_plan_id = self
            .platform
            .select_high_performance_from_plans(&available_power_plans);
        let (pending_journal_entries, journal_error) =
            match RestoreJournal::load_from_path(&self.journal_path) {
                Ok(j) => (j.entries, None),
                Err(err) => (Vec::new(), Some(err.to_string())),
            };

        let guard = self.state.lock().ok();
        let (
            switch_power_plan,
            switch_power_plan_on_battery,
            process_priority,
            dry_run,
            last_applied,
            last_recovery,
            recovery_dismissed,
            dry_run_log,
            runtime_warnings,
        ) = match guard {
            Some(g) => (
                g.switch_power_plan,
                g.switch_power_plan_on_battery,
                g.process_priority,
                g.dry_run,
                g.last_applied.clone(),
                g.last_recovery.clone(),
                g.recovery_dismissed,
                g.dry_run_log.clone(),
                g.runtime_warnings.clone(),
            ),
            None => (
                true,
                false,
                ProcessPriority::AboveNormal,
                false,
                None,
                None,
                false,
                Vec::new(),
                Vec::new(),
            ),
        };

        SystemSafetySnapshot {
            platform_name: self.platform.name().to_owned(),
            platform_supported: self.platform.is_supported(),
            supports_tray: self.platform.supports_tray(),
            can_elevate_process_priority: self.platform.can_elevate_process_priority(),
            active_power_plan,
            available_power_plans,
            high_performance_plan_id,
            switch_power_plan,
            switch_power_plan_on_battery,
            process_priority,
            dry_run,
            journal_path: self.journal_path.clone(),
            pending_journal_entries,
            journal_error,
            last_applied,
            last_recovery,
            recovery_dismissed,
            dry_run_log,
            runtime_warnings,
        }
    }

    fn entry_liveness_pid(entry: &RestoreEntry) -> Option<u32> {
        match &entry.action {
            RestoreAction::ProcessPriority { pid, .. } => Some(*pid),
            RestoreAction::PowerPlan { .. } => entry.engine_pid,
        }
    }

    fn next_entry_id(&self, prefix: &str) -> String {
        let seq = self
            .state
            .lock()
            .map(|mut g| {
                let s = g.next_seq;
                g.next_seq += 1;
                s
            })
            .unwrap_or(1);
        format!("{prefix}-{}-{seq}", now_unix_ms())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::{MockPlatform, MockPlatformCall};

    fn temp_journal(tag: &str) -> (PathBuf, PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("speedia_safety_test_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join("restore.json");
        (dir, path)
    }

    fn windows_above_normal_options() -> SystemTuningOptions {
        SystemTuningOptions {
            process_priority: ProcessPriority::AboveNormal,
            ..SystemTuningOptions::default()
        }
    }

    #[test]
    fn normal_apply_and_restore_switches_and_reverts_plan_and_priority() {
        let (dir, journal_path) = temp_journal("normal");
        let platform = Arc::new(MockPlatform::windows_with_high_performance());
        platform.add_running_pid(4242, ProcessPriority::Normal);

        let guard = SystemGuard::new(journal_path.clone(), platform.clone(), false);
        let outcome = guard.apply_for_engine(4242, &windows_above_normal_options());

        assert!(outcome.warnings.is_empty());
        assert_eq!(
            outcome.applied_power_plan.as_ref().map(|p| p.id.as_str()),
            Some("8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c")
        );
        assert_eq!(
            platform.active_plan().map(|p| p.id),
            Some("8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c".to_owned())
        );
        assert_eq!(
            platform.recorded_priority(4242),
            Some(ProcessPriority::AboveNormal)
        );
        assert!(journal_path.is_file());

        let loaded = RestoreJournal::load_from_path(&journal_path).expect("load active journal");
        assert_eq!(loaded.entries.len(), 2);

        let report = guard.restore_all();
        assert_eq!(report.remaining_entries, 0);
        assert!(report.warnings.is_empty());
        assert_eq!(report.restored_actions.len(), 2);
        assert_eq!(
            platform.active_plan().map(|p| p.id),
            Some("381b4222-f694-41f0-9685-ff5bb260df2e".to_owned())
        );
        assert_eq!(
            platform.recorded_priority(4242),
            Some(ProcessPriority::Normal)
        );
        assert!(!journal_path.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn simulated_crash_recovers_original_power_plan_on_startup() {
        let (dir, journal_path) = temp_journal("crash");
        let platform = Arc::new(MockPlatform::windows_with_high_performance());
        platform.add_running_pid(9001, ProcessPriority::Normal);

        let first_session = SystemGuard::new(journal_path.clone(), platform.clone(), false);
        first_session.apply_for_engine(
            9001,
            &SystemTuningOptions {
                switch_power_plan: true,
                switch_power_plan_on_battery: false,
                process_priority: ProcessPriority::High,
                dry_run: false,
            },
        );
        assert_eq!(
            platform.active_plan().map(|p| p.id),
            Some("8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c".to_owned())
        );

        // Simulate crash: drop without calling restore_all(), and child engine also dies.
        drop(first_session);
        platform.remove_running_pid(9001);
        assert!(journal_path.is_file());

        // Reopen SpeedIA: startup recovery restores Balanced and removes restore.json.
        let reopened = SystemGuard::new(journal_path.clone(), platform.clone(), false);
        let recovery = reopened.recover_on_startup();

        assert!(recovery.found_pending_entries);
        assert!(recovery.recovered);
        assert_eq!(recovery.remaining_entries, 0);
        assert!(recovery.skipped_active_pids.is_empty());
        assert!(
            recovery
                .restored_actions
                .iter()
                .any(|a| a.original_plan_id.as_deref()
                    == Some("381b4222-f694-41f0-9685-ff5bb260df2e"))
        );
        assert_eq!(
            platform.active_plan().map(|p| p.id),
            Some("381b4222-f694-41f0-9685-ff5bb260df2e".to_owned())
        );
        assert!(!journal_path.exists());

        let snap = reopened.snapshot();
        assert!(snap.last_recovery.is_some());
        assert!(!snap.recovery_dismissed);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn startup_recovery_skips_entries_when_engine_pid_is_still_running() {
        let (dir, journal_path) = temp_journal("active_pid");
        let platform = Arc::new(MockPlatform::windows_with_high_performance());
        platform.add_running_pid(7777, ProcessPriority::Normal);

        let guard = SystemGuard::new(journal_path.clone(), platform.clone(), false);
        guard.apply_for_engine(7777, &SystemTuningOptions::default());
        drop(guard);

        // Process 7777 is still alive when another SpeedIA instance opens.
        let second = SystemGuard::new(journal_path.clone(), platform.clone(), false);
        let recovery = second.recover_on_startup();

        assert!(recovery.found_pending_entries);
        assert!(!recovery.recovered);
        assert_eq!(recovery.skipped_active_pids, vec![7777]);
        assert!(
            recovery
                .warnings
                .iter()
                .any(|w| w.code == SafetyWarningCode::RecoverySkippedActiveEngine)
        );
        assert!(journal_path.is_file());
        assert_eq!(
            platform.active_plan().map(|p| p.id),
            Some("8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c".to_owned())
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_high_performance_plan_warns_and_keeps_original_plan() {
        let (dir, journal_path) = temp_journal("missing_plan");
        let platform = Arc::new(MockPlatform::windows_modern_standby());
        platform.add_running_pid(555, ProcessPriority::Normal);

        let guard = SystemGuard::new(journal_path.clone(), platform.clone(), false);
        let outcome = guard.apply_for_engine(555, &windows_above_normal_options());

        assert!(
            outcome
                .warnings
                .iter()
                .any(|w| w.code == SafetyWarningCode::PowerPlanMissing)
        );
        assert_eq!(
            platform.active_plan().map(|p| p.id),
            Some("381b4222-f694-41f0-9685-ff5bb260df2e".to_owned())
        );
        // Priority was still applied and no power plan call was made.
        assert_eq!(
            platform.recorded_priority(555),
            Some(ProcessPriority::AboveNormal)
        );
        assert!(
            !platform
                .calls()
                .iter()
                .any(|c| matches!(c, MockPlatformCall::SetPowerPlan(_)))
        );

        let report = guard.restore_all();
        assert_eq!(report.remaining_entries, 0);
        assert_eq!(
            platform.recorded_priority(555),
            Some(ProcessPriority::Normal)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dry_run_mode_logs_actions_without_mutating_os_or_writing_journal() {
        let (dir, journal_path) = temp_journal("dry_run");
        let platform = Arc::new(MockPlatform::windows_with_high_performance());
        platform.add_running_pid(333, ProcessPriority::Normal);

        let guard = SystemGuard::new(journal_path.clone(), platform.clone(), true);
        let outcome = guard.apply_for_engine(333, &SystemTuningOptions::default());

        assert!(outcome.dry_run);
        assert!(!outcome.dry_run_records.is_empty());
        assert!(
            outcome
                .warnings
                .iter()
                .any(|w| w.code == SafetyWarningCode::DryRunSimulated)
        );
        assert!(platform.calls().is_empty());
        assert!(!journal_path.exists());
        assert_eq!(
            platform.active_plan().map(|p| p.id),
            Some("381b4222-f694-41f0-9685-ff5bb260df2e".to_owned())
        );
        assert_eq!(
            platform.recorded_priority(333),
            Some(ProcessPriority::Normal)
        );

        let restore = guard.restore_all();
        assert!(restore.dry_run);
        assert!(!restore.dry_run_records.is_empty());
        assert!(platform.calls().is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_failure_rolls_back_journal_and_restore_failure_keeps_journal() {
        let (dir, journal_path) = temp_journal("failures");
        let platform = Arc::new(MockPlatform::windows_with_high_performance());
        platform.add_running_pid(808, ProcessPriority::Normal);
        platform.set_fail_power_plan(true);

        let guard = SystemGuard::new(journal_path.clone(), platform.clone(), false);
        let outcome = guard.apply_for_engine(
            808,
            &SystemTuningOptions {
                switch_power_plan: true,
                switch_power_plan_on_battery: false,
                process_priority: ProcessPriority::Normal,
                dry_run: false,
            },
        );
        assert!(
            outcome
                .warnings
                .iter()
                .any(|w| w.code == SafetyWarningCode::PowerPlanSwitchFailed)
        );
        assert!(!journal_path.exists());

        // Now allow apply, then fail restore: journal entry must be retained for retry!
        platform.set_fail_power_plan(false);
        guard.apply_for_engine(
            808,
            &SystemTuningOptions {
                switch_power_plan: true,
                switch_power_plan_on_battery: false,
                process_priority: ProcessPriority::Normal,
                dry_run: false,
            },
        );
        assert!(journal_path.is_file());

        platform.set_fail_power_plan(true);
        let restore_fail = guard.restore_all();
        assert_eq!(restore_fail.remaining_entries, 1);
        assert!(
            restore_fail
                .warnings
                .iter()
                .any(|w| w.code == SafetyWarningCode::PowerPlanRestoreFailed)
        );
        assert!(journal_path.is_file());

        // Retry restore after transient error clears: entry is restored and file deleted.
        platform.set_fail_power_plan(false);
        let restore_ok = guard.restore_all();
        assert_eq!(restore_ok.remaining_entries, 0);
        assert!(!journal_path.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn already_on_high_performance_plan_skips_power_plan_mutation() {
        let (dir, journal_path) = temp_journal("already_optimal");
        let platform = Arc::new(MockPlatform::windows_with_high_performance());
        platform.set_active_plan_direct("8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c");

        let guard = SystemGuard::new(journal_path.clone(), platform.clone(), false);
        let outcome = guard.apply_for_engine(
            123,
            &SystemTuningOptions {
                switch_power_plan: true,
                switch_power_plan_on_battery: false,
                process_priority: ProcessPriority::Normal,
                dry_run: false,
            },
        );

        assert!(
            outcome
                .warnings
                .iter()
                .any(|w| w.code == SafetyWarningCode::PowerPlanAlreadyOptimal)
        );
        assert!(platform.calls().is_empty());
        assert!(!journal_path.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn battery_power_skips_power_plan_switch_by_default() {
        let (dir, journal_path) = temp_journal("battery_default");
        let platform = Arc::new(MockPlatform::windows_with_high_performance());
        platform.set_power_source(crate::PowerSource::Battery);
        platform.add_running_pid(4040, ProcessPriority::Normal);

        let guard = SystemGuard::new(journal_path.clone(), platform.clone(), false);
        let outcome = guard.apply_for_engine(4040, &SystemTuningOptions::default());

        assert!(
            !platform
                .calls()
                .iter()
                .any(|c| matches!(c, MockPlatformCall::SetPowerPlan(_))),
            "must not switch power plan on battery by default"
        );
        assert_eq!(
            platform.active_plan().map(|p| p.id),
            Some("381b4222-f694-41f0-9685-ff5bb260df2e".to_owned())
        );
        assert!(outcome.applied_power_plan.is_none());
        assert!(
            outcome
                .warnings
                .iter()
                .any(|w| w.code == SafetyWarningCode::PowerPlanSkippedOnBattery)
        );

        let _ = guard.restore_all();

        // Explicit opt-in switches power plan even on battery and restores on stop.
        let opt_in = guard.apply_for_engine(
            4040,
            &SystemTuningOptions {
                switch_power_plan: true,
                switch_power_plan_on_battery: true,
                process_priority: ProcessPriority::AboveNormal,
                dry_run: false,
            },
        );
        assert!(opt_in.warnings.is_empty());
        assert_eq!(
            platform.active_plan().map(|p| p.id).as_deref(),
            Some("8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c")
        );

        let _ = guard.restore_all();
        assert_eq!(
            platform.active_plan().map(|p| p.id).as_deref(),
            Some("381b4222-f694-41f0-9685-ff5bb260df2e")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recycled_pid_with_different_identity_still_recovers_power_plan() {
        let (dir, journal_path) = temp_journal("recycled_pid");
        let platform = Arc::new(MockPlatform::windows_with_high_performance());
        platform.add_running_pid_with_identity(
            9001,
            ProcessPriority::Normal,
            10_000,
            Some("C:\\SpeedIA\\engines\\llama-server.exe".to_owned()),
        );

        let first = SystemGuard::new(journal_path.clone(), platform.clone(), false);
        first.apply_for_engine(9001, &SystemTuningOptions::default());
        drop(first);

        // Simulate crash + OS recycling PID 9001 to a completely different process.
        platform.add_running_pid_with_identity(
            9001,
            ProcessPriority::Normal,
            99_999,
            Some("C:\\Windows\\System32\\svchost.exe".to_owned()),
        );

        let reopened = SystemGuard::new(journal_path.clone(), platform.clone(), false);
        let recovery = reopened.recover_on_startup();
        assert!(recovery.recovered);
        assert!(recovery.skipped_active_pids.is_empty());
        assert_eq!(
            platform.active_plan().map(|p| p.id).as_deref(),
            Some("381b4222-f694-41f0-9685-ff5bb260df2e")
        );
        assert!(!journal_path.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_all_never_elevates_priority_and_respects_action_pid_identity() {
        let (dir, journal_path) = temp_journal("no_elevate");
        let platform = Arc::new(MockPlatform::windows_with_high_performance());
        platform.add_running_pid_with_identity(
            5050,
            ProcessPriority::Normal,
            42_000,
            Some("C:\\SpeedIA\\engines\\llama-server.exe".to_owned()),
        );

        // Tampered journal claiming original_priority was High while current priority is Normal.
        let mut tampered = RestoreJournal::new();
        tampered.push(RestoreEntry {
            id: "prio-tampered".to_owned(),
            created_at_unix_ms: 1,
            owner_pid: std::process::id(),
            session_id: None,
            engine_pid: Some(5050),
            engine_process_created_at_100ns: Some(42_000),
            engine_image_name: Some("C:\\SpeedIA\\engines\\llama-server.exe".to_owned()),
            action: RestoreAction::ProcessPriority {
                pid: 5050,
                original_priority: ProcessPriority::High,
                target_priority: ProcessPriority::AboveNormal,
            },
        });
        tampered.save_to_path(&journal_path).expect("save tampered");

        let guard = SystemGuard::new(journal_path.clone(), platform.clone(), false);
        let report = guard.restore_all();
        assert_eq!(report.remaining_entries, 0);
        assert_eq!(
            platform.recorded_priority(5050),
            Some(ProcessPriority::Normal),
            "restore_all must never elevate a process priority above its current level"
        );
        assert!(platform.calls().is_empty());

        // Also test recover_on_startup checking action.pid (6060) even when entry.engine_pid differs.
        platform.add_running_pid_with_identity(
            6060,
            ProcessPriority::High,
            77_000,
            Some("C:\\SpeedIA\\engines\\llama-server.exe".to_owned()),
        );
        let mut action_pid_journal = RestoreJournal::new();
        action_pid_journal.push(RestoreEntry {
            id: "prio-mismatch-pid".to_owned(),
            created_at_unix_ms: 2,
            owner_pid: 999_999,
            session_id: None,
            engine_pid: Some(888_888),
            engine_process_created_at_100ns: Some(77_000),
            engine_image_name: Some("C:\\SpeedIA\\engines\\llama-server.exe".to_owned()),
            action: RestoreAction::ProcessPriority {
                pid: 6060,
                original_priority: ProcessPriority::Normal,
                target_priority: ProcessPriority::High,
            },
        });
        action_pid_journal
            .save_to_path(&journal_path)
            .expect("save action_pid journal");

        let rec = guard.recover_on_startup();
        assert_eq!(rec.skipped_active_pids, vec![6060]);
        assert!(!rec.recovered);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_all_preserves_foreign_session_entries() {
        let (dir, journal_path) = temp_journal("foreign_restore");
        let platform = Arc::new(MockPlatform::windows_with_high_performance());
        platform.add_running_pid(1001, ProcessPriority::Normal);

        let guard_a = SystemGuard::new(journal_path.clone(), platform.clone(), false);
        guard_a.apply_for_engine(1001, &windows_above_normal_options());
        assert_eq!(
            platform.active_plan().map(|p| p.id).as_deref(),
            Some("8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c")
        );
        assert_eq!(
            platform.recorded_priority(1001),
            Some(ProcessPriority::AboveNormal)
        );

        // Second instance calls restore_all(): must NOT revert or delete guard_a's entries!
        let guard_b = SystemGuard::new(journal_path.clone(), platform.clone(), false);
        let b_report = guard_b.restore_all();
        assert!(
            b_report.restored_actions.is_empty(),
            "foreign instance must not restore guard_a's entries"
        );
        assert_eq!(
            platform.active_plan().map(|p| p.id).as_deref(),
            Some("8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c"),
            "foreign instance must not revert guard_a's power plan"
        );
        assert_eq!(
            platform.recorded_priority(1001),
            Some(ProcessPriority::AboveNormal),
            "foreign instance must not degrade guard_a's engine priority"
        );
        assert!(journal_path.is_file());

        // Original owner restores cleanly.
        let a_report = guard_a.restore_all();
        assert_eq!(a_report.remaining_entries, 0);
        assert_eq!(
            platform.active_plan().map(|p| p.id).as_deref(),
            Some("381b4222-f694-41f0-9685-ff5bb260df2e")
        );
        assert!(!journal_path.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_for_engine_quarantines_corrupt_journal_and_aborts_os_mutation() {
        let (dir, journal_path) = temp_journal("corrupt_apply");
        std::fs::write(&journal_path, "{corrupt json").expect("write corrupt journal");
        let platform = Arc::new(MockPlatform::windows_with_high_performance());
        platform.add_running_pid(3003, ProcessPriority::Normal);

        let guard = SystemGuard::new(journal_path.clone(), platform.clone(), false);
        let outcome = guard.apply_for_engine(3003, &SystemTuningOptions::default());

        assert!(
            platform.calls().is_empty(),
            "must abort OS mutations when restore.json is corrupt"
        );
        assert!(outcome.applied_power_plan.is_none());
        assert!(outcome.applied_priority.is_none());
        assert!(!outcome.warnings.is_empty());

        let backups: Vec<_> = std::fs::read_dir(&dir)
            .expect("read dir")
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".corrupt."))
            .collect();
        assert_eq!(
            backups.len(),
            1,
            "corrupt restore.json must be quarantined as a backup copy"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_engine_process_does_not_overwrite_foreign_session_entries() {
        let (dir, journal_path) = temp_journal("foreign_update");
        let platform = Arc::new(MockPlatform::windows_with_high_performance());
        platform.add_running_pid(1001, ProcessPriority::Normal);
        platform.add_running_pid(2002, ProcessPriority::Normal);
        platform.add_running_pid(2003, ProcessPriority::Normal);

        let guard_a = SystemGuard::new(journal_path.clone(), platform.clone(), false);
        guard_a.apply_for_engine(1001, &windows_above_normal_options());

        let guard_b = SystemGuard::new(journal_path.clone(), platform.clone(), false);
        guard_b.apply_for_engine(2002, &windows_above_normal_options());
        let warnings =
            guard_b.update_engine_process(Some(2002), 2003, &windows_above_normal_options());
        assert!(warnings.is_empty());

        let loaded = RestoreJournal::load_from_path(&journal_path).expect("load journal");
        assert!(
            loaded.entries.iter().any(|e| e.engine_pid == Some(1001)),
            "guard_a's entry must preserve its original engine_pid=1001"
        );
        assert!(
            loaded.entries.iter().any(|e| e.engine_pid == Some(2003)),
            "guard_b's entry must be updated to engine_pid=2003"
        );

        let _ = guard_b.restore_all();
        let _ = guard_a.restore_all();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn toggling_dry_run_mid_session_never_skips_real_windows_restoration() {
        let (dir, journal_path) = temp_journal("dry_run_desync");
        let platform = Arc::new(MockPlatform::windows_with_high_performance());
        platform.add_running_pid(7171, ProcessPriority::Normal);

        // 1. Start in dry-run mode (populates simulated_pending).
        let guard = SystemGuard::new(journal_path.clone(), platform.clone(), true);
        guard.apply_for_engine(7171, &SystemTuningOptions::default());

        // 2. Disable dry-run and stop.
        guard.set_dry_run(false);
        let _ = guard.restore_all();

        // 3. Start in real mode: Windows switches to High Performance and writes restore.json.
        guard.apply_for_engine(7171, &SystemTuningOptions::default());
        assert_eq!(
            platform.active_plan().map(|p| p.id).as_deref(),
            Some("8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c")
        );
        assert!(journal_path.is_file());

        // 4. Enable dry-run before stopping.
        guard.set_dry_run(true);

        // 5. Stop: real changes in restore.json MUST still be reverted in Windows!
        let report = guard.restore_all();
        assert_eq!(
            report.remaining_entries, 0,
            "real journal entries must be restored even if dry_run was enabled afterwards"
        );
        assert_eq!(
            platform.active_plan().map(|p| p.id).as_deref(),
            Some("381b4222-f694-41f0-9685-ff5bb260df2e"),
            "Windows must be restored to Balanced even if dry_run was toggled on"
        );
        assert_eq!(
            platform.recorded_priority(7171),
            Some(ProcessPriority::Normal)
        );
        assert!(!journal_path.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn snapshot_derives_high_performance_plan_without_duplicate_powercfg_list() {
        let (dir, journal_path) = temp_journal("single_list_query");
        let platform = Arc::new(MockPlatform::windows_with_high_performance());
        let guard = SystemGuard::new(journal_path, platform.clone(), false);

        platform.clear_calls();
        let snap = guard.snapshot();
        assert_eq!(
            snap.high_performance_plan_id.as_deref(),
            Some("8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c")
        );
        let (list_calls, hp_calls) = platform.power_plan_query_counts();
        assert_eq!(list_calls, 1, "snapshot should list power plans once");
        assert_eq!(
            hp_calls, 0,
            "snapshot must derive high_performance_plan_id from already-listed plans"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_all_reports_warning_when_set_process_priority_fails() {
        let (dir, journal_path) = temp_journal("h15_prio_restore_fail");
        let platform = Arc::new(MockPlatform::windows_with_high_performance());
        platform.add_running_pid(9191, ProcessPriority::Normal);
        let guard = SystemGuard::new(journal_path, platform.clone(), false);

        let opts = SystemTuningOptions {
            switch_power_plan: false,
            process_priority: ProcessPriority::High,
            ..SystemTuningOptions::default()
        };
        guard.apply_for_engine(9191, &opts);
        assert_eq!(
            platform.recorded_priority(9191),
            Some(ProcessPriority::High)
        );

        // Simulate SetPriorityClass failing during restore_all().
        platform.set_fail_priority(true);
        let report = guard.restore_all();
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.code == SafetyWarningCode::ProcessPriorityFailed),
            "restore_all() must emit ProcessPriorityFailed warning instead of discarding error: {report:?}"
        );
        assert!(
            !report
                .restored_actions
                .iter()
                .any(|a| a.kind == "process_priority"),
            "failed priority restoration must not be reported as restored: {report:?}"
        );
        assert_eq!(report.remaining_entries, 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_journal_is_reported_in_recovery_and_snapshot() {
        let (dir, journal_path) = temp_journal("h15_corrupt_report");
        std::fs::write(&journal_path, "{broken json").expect("write corrupt journal");
        let platform = Arc::new(MockPlatform::windows_with_high_performance());
        let guard = SystemGuard::new(journal_path, platform, false);

        let recovery = guard.recover_on_startup();
        assert!(recovery.found_pending_entries);
        assert!(!recovery.recovered);
        assert!(
            recovery.journal_error.is_some(),
            "recover_on_startup must report journal_error for corrupt restore.json: {recovery:?}"
        );

        let snap = guard.snapshot();
        assert!(
            snap.journal_error.is_some(),
            "snapshot() must expose journal_error instead of hiding corruption as clean: {snap:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn active_modified_power_plan_name_tracks_real_vs_dry_run_changes() {
        let (dir, journal_path) = temp_journal("h16_modified_plan");
        let platform = Arc::new(MockPlatform::windows_with_high_performance());
        platform.add_running_pid(4400, ProcessPriority::Normal);

        // Dry-run never reports Windows power plan as modified.
        let dry_guard = SystemGuard::new(journal_path.clone(), platform.clone(), true);
        dry_guard.apply_for_engine(4400, &SystemTuningOptions::default());
        assert_eq!(dry_guard.active_modified_power_plan_name(), None);

        // Real mode reports the applied High Performance plan until restored.
        let guard = SystemGuard::new(journal_path, platform, false);
        assert_eq!(guard.active_modified_power_plan_name(), None);
        guard.apply_for_engine(4400, &SystemTuningOptions::default());
        assert_eq!(
            guard.active_modified_power_plan_name().as_deref(),
            Some("High performance")
        );
        let _ = guard.restore_all();
        assert_eq!(guard.active_modified_power_plan_name(), None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn t08_dry_run_with_pid_zero_uses_engine_process_text_instead_of_pid_0() {
        let (dir, journal_path) = temp_journal("t08_pid_zero");
        let platform = Arc::new(MockPlatform::windows_with_high_performance());
        let dry_guard = SystemGuard::new(journal_path, platform, true);
        let opts = SystemTuningOptions {
            dry_run: true,
            process_priority: ProcessPriority::AboveNormal,
            ..SystemTuningOptions::default()
        };

        let apply = dry_guard.apply_for_engine(0, &opts);
        assert!(
            apply
                .dry_run_records
                .iter()
                .all(|r| !r.description.contains("PID 0")),
            "dry-run apply must not mention 'PID 0': {:?}",
            apply.dry_run_records
        );
        assert!(
            apply.dry_run_records.iter().any(|r| r
                .description
                .contains("of the engine process to 'above_normal'")),
            "dry-run apply with pid=0 should refer to 'the engine process': {:?}",
            apply.dry_run_records
        );

        let restore = dry_guard.restore_all();
        assert!(
            restore
                .dry_run_records
                .iter()
                .all(|r| !r.description.contains("PID 0")),
            "dry-run restore must not mention 'PID 0': {:?}",
            restore.dry_run_records
        );
        assert!(
            restore
                .dry_run_records
                .iter()
                .any(|r| r.description.contains("for the engine process")),
            "dry-run restore with pid=0 should refer to 'the engine process': {:?}",
            restore.dry_run_records
        );

        // Non-zero PID still preserves explicit PID formatting.
        let apply_real_pid = dry_guard.apply_for_engine(4321, &opts);
        assert!(
            apply_real_pid
                .dry_run_records
                .iter()
                .any(|r| r.description.contains("PID 4321")),
            "dry-run apply with real PID should keep 'PID 4321': {:?}",
            apply_real_pid.dry_run_records
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn linux_power_profile_switches_journals_and_restores_cleanly() {
        let (dir, journal_path) = temp_journal("linux_power_profile");
        let platform = Arc::new(MockPlatform::linux_with_performance());
        platform.add_running_pid(9001, ProcessPriority::Normal);
        let guard = SystemGuard::new(journal_path.clone(), platform.clone(), false);

        let outcome = guard.apply_for_engine(9001, &SystemTuningOptions::default());
        assert_eq!(
            outcome.applied_power_plan.as_ref().map(|p| p.id.as_str()),
            Some("performance")
        );
        assert_eq!(
            platform.active_plan().map(|p| p.id).as_deref(),
            Some("performance")
        );
        assert!(
            journal_path.is_file(),
            "restore.json must be written on Linux"
        );

        let restored = guard.restore_all();
        assert_eq!(restored.remaining_entries, 0);
        assert_eq!(
            platform.active_plan().map(|p| p.id).as_deref(),
            Some("balanced"),
            "Linux power profile must be restored back to balanced"
        );
        assert!(!journal_path.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unprivileged_platform_defaults_to_normal_and_skips_journal_write_for_elevation() {
        let (dir, journal_path) = temp_journal("unprivileged_priority_d44");
        let platform = Arc::new(MockPlatform::linux_with_performance());
        platform.set_can_elevate_priority(false);
        platform.add_running_pid(9002, ProcessPriority::Normal);
        let guard = SystemGuard::new(journal_path.clone(), platform.clone(), false);

        let snap = guard.snapshot();
        assert!(!snap.can_elevate_process_priority);
        assert_eq!(snap.process_priority, ProcessPriority::Normal);

        // Requesting AboveNormal without privilege warns cleanly and never writes restore.json
        // for the priority entry.
        let outcome = guard.apply_for_engine(
            9002,
            &SystemTuningOptions {
                switch_power_plan: false,
                switch_power_plan_on_battery: false,
                process_priority: ProcessPriority::AboveNormal,
                dry_run: false,
            },
        );
        assert!(
            outcome
                .warnings
                .iter()
                .any(|w| w.code == SafetyWarningCode::ProcessPriorityUnsupported),
            "expected ProcessPriorityUnsupported warning, got {:?}",
            outcome.warnings
        );
        assert!(
            !journal_path.exists(),
            "restore.json must not be created when elevation is skipped upfront"
        );
        assert_eq!(
            platform.recorded_priority(9002),
            Some(ProcessPriority::Normal)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn linux_dry_run_messages_use_os_neutral_wording() {
        let (dir, journal_path) = temp_journal("linux_neutral_dry_run");
        let platform = Arc::new(MockPlatform::linux_with_performance());
        let guard = SystemGuard::new(journal_path, platform, true);
        let outcome = guard.apply_for_engine(9003, &SystemTuningOptions::default());

        let all_messages = outcome
            .dry_run_records
            .iter()
            .map(|r| r.description.as_str())
            .chain(outcome.warnings.iter().map(|w| w.message.as_str()))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !all_messages.contains("powercfg"),
            "neutral dry-run must not reference powercfg:\n{all_messages}"
        );
        assert!(
            !all_messages.contains("Windows"),
            "neutral dry-run must not reference Windows:\n{all_messages}"
        );
        assert!(
            !all_messages.contains("Modern Standby"),
            "neutral dry-run must not reference Modern Standby:\n{all_messages}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
