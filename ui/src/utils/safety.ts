import type { SystemSafetySnapshot } from "../types/speedia";

export interface ActiveModifiedPowerPlan {
  appliedName: string;
  originalName: string;
}

/**
 * Returns the actively modified OS power plan details when SpeedIA switched away
 * from the user's original power plan in real mode (never in dry-run).
 */
export function getActiveModifiedPowerPlan(
  safety: SystemSafetySnapshot | null,
): ActiveModifiedPowerPlan | null {
  if (!safety) {
    return null;
  }

  const last = safety.last_applied;
  if (
    last &&
    !last.dry_run &&
    last.applied_power_plan &&
    last.original_power_plan &&
    last.applied_power_plan.id.toLowerCase() !==
      last.original_power_plan.id.toLowerCase()
  ) {
    return {
      appliedName: last.applied_power_plan.name,
      originalName: last.original_power_plan.name,
    };
  }

  for (const entry of safety.pending_journal_entries) {
    if (entry.action.kind === "power_plan") {
      if (
        entry.action.target_plan_id.toLowerCase() !==
        entry.action.original_plan_id.toLowerCase()
      ) {
        return {
          appliedName:
            entry.action.target_plan_name ?? entry.action.target_plan_id,
          originalName: entry.action.original_plan_name,
        };
      }
    }
  }

  return null;
}
