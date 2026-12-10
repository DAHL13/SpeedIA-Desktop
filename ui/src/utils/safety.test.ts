import { describe, expect, it } from "vitest";

import type { SystemSafetySnapshot } from "../types/speedia";
import { getActiveModifiedPowerPlan } from "./safety";

function baseSafety(
  overrides: Partial<SystemSafetySnapshot> = {},
): SystemSafetySnapshot {
  return {
    platform_name: "windows",
    platform_supported: true,
    supports_tray: true,
    active_power_plan: {
      id: "381b4222-f694-41f0-9685-ff5bb260df2e",
      name: "Balanced",
    },
    available_power_plans: [],
    high_performance_plan_id: "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c",
    switch_power_plan: true,
    switch_power_plan_on_battery: false,
    process_priority: "above_normal",
    dry_run: false,
    journal_path: "C:\\Users\\test\\AppData\\Roaming\\SpeedIA\\restore.json",
    pending_journal_entries: [],
    journal_error: null,
    last_applied: null,
    last_recovery: null,
    recovery_dismissed: false,
    dry_run_log: [],
    runtime_warnings: [],
    ...overrides,
  };
}

describe("getActiveModifiedPowerPlan", () => {
  it("returns null when no real power plan switch is active or dry-run is used", () => {
    expect(getActiveModifiedPowerPlan(null)).toBeNull();
    expect(getActiveModifiedPowerPlan(baseSafety())).toBeNull();
    expect(
      getActiveModifiedPowerPlan(
        baseSafety({
          dry_run: true,
          last_applied: {
            applied_power_plan: {
              id: "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c",
              name: "High performance",
            },
            original_power_plan: {
              id: "381b4222-f694-41f0-9685-ff5bb260df2e",
              name: "Balanced",
            },
            applied_priority: "above_normal",
            dry_run: true,
            warnings: [],
            dry_run_records: [],
          },
        }),
      ),
    ).toBeNull();
  });

  it("reports modified power plan from real last_applied outcome", () => {
    const modified = getActiveModifiedPowerPlan(
      baseSafety({
        last_applied: {
          applied_power_plan: {
            id: "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c",
            name: "High performance",
          },
          original_power_plan: {
            id: "381b4222-f694-41f0-9685-ff5bb260df2e",
            name: "Balanced",
          },
          applied_priority: "above_normal",
          dry_run: false,
          warnings: [],
          dry_run_records: [],
        },
      }),
    );
    expect(modified).toEqual({
      appliedName: "High performance",
      originalName: "Balanced",
    });
  });

  it("falls back to pending power_plan restore journal entry", () => {
    const modified = getActiveModifiedPowerPlan(
      baseSafety({
        pending_journal_entries: [
          {
            id: "power-1",
            created_at_unix_ms: 1,
            owner_pid: 100,
            engine_pid: 200,
            action: {
              kind: "power_plan",
              original_plan_id: "381b4222-f694-41f0-9685-ff5bb260df2e",
              original_plan_name: "Equilibrado",
              target_plan_id: "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c",
              target_plan_name: "Alto rendimiento",
            },
          },
        ],
      }),
    );
    expect(modified).toEqual({
      appliedName: "Alto rendimiento",
      originalName: "Equilibrado",
    });
  });
});
