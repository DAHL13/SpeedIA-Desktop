use std::process::ExitCode;
use std::sync::Arc;

use speedia_platform::{RecoveryReport, SystemGuard, current_platform};

use crate::args::SystemCommand;
use crate::resolve_cli_paths;

pub(crate) fn handle_system_command(action: SystemCommand) -> ExitCode {
    let Ok(paths) = resolve_cli_paths() else {
        return ExitCode::FAILURE;
    };
    let platform: Arc<dyn speedia_platform::Platform> = Arc::from(current_platform());

    match action {
        SystemCommand::Status { json } => {
            let guard = SystemGuard::new(paths.restore_journal_path(), platform, false);
            let snap = guard.snapshot();
            if json {
                match serde_json::to_string_pretty(&snap) {
                    Ok(out) => println!("{out}"),
                    Err(err) => {
                        eprintln!("Failed to serialize system safety status: {err}");
                        return ExitCode::FAILURE;
                    }
                }
            } else {
                println!(
                    "Platform: {} (supported: {}, tray: {})",
                    snap.platform_name, snap.platform_supported, snap.supports_tray
                );
                match &snap.active_power_plan {
                    Some(plan) => println!("Active power plan: {} ({})", plan.name, plan.id),
                    None => println!("Active power plan: unavailable"),
                }
                match &snap.high_performance_plan_id {
                    Some(id) => println!("High-performance plan: {id}"),
                    None => println!(
                        "High-performance plan: not available on this host (Modern Standby or unsupported)"
                    ),
                }
                if !snap.available_power_plans.is_empty() {
                    println!(
                        "Available power plans ({}):",
                        snap.available_power_plans.len()
                    );
                    for plan in &snap.available_power_plans {
                        println!("  - {} ({})", plan.name, plan.id);
                    }
                }
                if !snap.can_elevate_process_priority {
                    println!(
                        "Process priority: Normal (elevating priority requires RLIMIT_NICE/CAP_SYS_NICE or root on this OS)"
                    );
                }
                println!("Restore journal: {}", snap.journal_path.display());
                if let Some(err) = &snap.journal_error {
                    eprintln!("Restore journal error: {err}");
                }
                println!(
                    "Pending journal entries: {}",
                    snap.pending_journal_entries.len()
                );
                for entry in &snap.pending_journal_entries {
                    let action_desc = match &entry.action {
                        speedia_core::restore::RestoreAction::PowerPlan {
                            original_plan_name,
                            original_plan_id,
                            target_plan_name,
                            target_plan_id,
                        } => {
                            let target = target_plan_name.as_deref().unwrap_or(target_plan_id);
                            format!(
                                "power_plan: restore '{original_plan_name}' ({original_plan_id}) from '{target}'"
                            )
                        }
                        speedia_core::restore::RestoreAction::ProcessPriority {
                            pid,
                            original_priority,
                            target_priority,
                        } => format!(
                            "process_priority: PID {pid} ({target_priority} -> {original_priority})"
                        ),
                    };
                    println!("  - [{}] {action_desc}", entry.id);
                }
            }
            if snap.journal_error.is_some() {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            }
        }
        SystemCommand::Recover { dry_run, json } => {
            let guard = SystemGuard::new(paths.restore_journal_path(), platform, dry_run);
            let report = guard.recover_on_startup();
            if json {
                match serde_json::to_string_pretty(&report) {
                    Ok(out) => println!("{out}"),
                    Err(err) => {
                        eprintln!("Failed to serialize recovery report: {err}");
                        return ExitCode::FAILURE;
                    }
                }
            } else {
                print_recovery_report(&report);
            }
            recovery_exit_code(&report, dry_run)
        }
    }
}

pub(crate) fn recovery_exit_code(report: &RecoveryReport, dry_run: bool) -> ExitCode {
    if report.journal_error.is_some()
        || (!dry_run
            && report.found_pending_entries
            && !report.recovered
            && report.skipped_active_pids.is_empty())
    {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

pub(crate) fn print_recovery_report(report: &RecoveryReport) {
    if let Some(err) = &report.journal_error {
        eprintln!("Restore journal error: {err}");
    }
    if !report.found_pending_entries {
        println!("Restore journal is clean; no pending entries to recover.");
        return;
    }

    println!(
        "Startup recovery (dry_run={}, recovered={}, remaining_entries={}):",
        report.dry_run, report.recovered, report.remaining_entries
    );
    for action in &report.restored_actions {
        println!("  [restored] {}", action.summary);
    }
    for rec in &report.dry_run_records {
        println!("  {}", rec.description);
    }
    for warning in &report.warnings {
        eprintln!("  Warning ({:?}): {}", warning.code, warning.message);
    }
}

pub(crate) fn run_startup_recovery_if_applicable(
    guard: &SystemGuard,
    dry_run: bool,
) -> Option<RecoveryReport> {
    // T-08: In --dry-run / --system-dry-run mode the restore journal is never modified during this
    // run, so do not emit repeated "previous unexpected shutdown" notices.
    if dry_run {
        return None;
    }
    let recovery = guard.recover_on_startup();
    recovery.found_pending_entries.then_some(recovery)
}
