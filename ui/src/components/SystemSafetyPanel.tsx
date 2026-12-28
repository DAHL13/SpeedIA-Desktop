import { RefreshCw, ShieldCheck, Trash2 } from "lucide-react";
import { useState } from "react";
import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";

import { createTauriTransport } from "../api";
import type {
  ProcessPriority,
  RestoreEntry,
  SafetyWarning,
  SystemSafetySnapshot,
} from "../types/speedia";
import { sanitizeDisplayText } from "../utils/format";
import {
  formatDryRunRecord,
  formatPriorityLabel,
  formatSafetyWarning,
  formatUserError,
} from "../utils/localize";

interface SystemSafetyPanelProps {
  safety: SystemSafetySnapshot | null;
  engineActive: boolean;
  onSafetyChange: (next: SystemSafetySnapshot) => void;
  onRefresh: () => Promise<void>;
  onUpdateSettings?: (
    switchPowerPlan: boolean,
    switchPowerPlanOnBattery: boolean,
    processPriority: ProcessPriority,
    dryRun: boolean,
  ) => Promise<SystemSafetySnapshot>;
  onClearDryRunLog?: () => Promise<SystemSafetySnapshot>;
}

function formatJournalEntry(entry: RestoreEntry, t: TFunction): string {
  if (entry.action.kind === "power_plan") {
    return t("safety.journalEntryPower", {
      originalName: entry.action.original_plan_name,
      originalId: entry.action.original_plan_id,
      targetId: entry.action.target_plan_id,
    });
  }
  return t("safety.journalEntryPriority", {
    pid: entry.action.pid,
    original: formatPriorityLabel(entry.action.original_priority, t),
    target: formatPriorityLabel(entry.action.target_priority, t),
  });
}

export function SystemSafetyPanel({
  safety,
  engineActive,
  onSafetyChange,
  onRefresh,
  onUpdateSettings,
  onClearDryRunLog,
}: SystemSafetyPanelProps) {
  const { t } = useTranslation();
  const [saving, setSaving] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  if (!safety) {
    return null;
  }

  const updateSettings = async (
    switchPowerPlan: boolean,
    switchPowerPlanOnBattery: boolean,
    processPriority: ProcessPriority,
    dryRun: boolean,
  ) => {
    setSaving(true);
    setErrorMsg(null);
    try {
      const updated = onUpdateSettings
        ? await onUpdateSettings(
            switchPowerPlan,
            switchPowerPlanOnBattery,
            processPriority,
            dryRun,
          )
        : await createTauriTransport().updateSystemSafetySettings(
            switchPowerPlan,
            switchPowerPlanOnBattery,
            processPriority,
            dryRun,
          );
      onSafetyChange(updated);
    } catch (err) {
      setErrorMsg(
        formatUserError(err instanceof Error ? err.message : String(err), t),
      );
    } finally {
      setSaving(false);
    }
  };

  const handleClearDryRunLog = async () => {
    setErrorMsg(null);
    try {
      const updated = onClearDryRunLog
        ? await onClearDryRunLog()
        : await createTauriTransport().clearDryRunLog();
      onSafetyChange(updated);
    } catch (err) {
      setErrorMsg(
        formatUserError(err instanceof Error ? err.message : String(err), t),
      );
    }
  };

  const combinedWarnings: SafetyWarning[] = [
    ...(safety.last_applied?.warnings ?? []),
    ...safety.runtime_warnings,
  ];

  return (
    <section className="card" aria-labelledby="safety-heading">
      <div className="card-header-row">
        <div className="card-title-row">
          <span className="section-icon-box" aria-hidden="true">
            <ShieldCheck size={16} />
          </span>
          <div className="card-title-text">
            <h2 id="safety-heading" className="card-title">
              {t("safety.heading")}
            </h2>
            <p className="card-muted">{t("safety.description")}</p>
          </div>
        </div>

        <button
          type="button"
          className="btn btn-secondary btn-sm"
          disabled={saving}
          onClick={() => void onRefresh()}
        >
          <RefreshCw size={13} aria-hidden="true" />
          {t("safety.refresh")}
        </button>
      </div>

      <div className="card-body">

      {errorMsg && (
        <p className="error-banner" role="alert">
          {errorMsg}
        </p>
      )}

      <div className="stack-md">
        <dl className="status-grid">
          <div className="status-item">
            <dt>{t("safety.activePlan")}</dt>
            <dd>
              {safety.active_power_plan ? (
                <>
                  {safety.active_power_plan.name}{" "}
                  <span className="muted-inline mono-text">
                    ({safety.active_power_plan.id})
                  </span>
                </>
              ) : (
                t("common.unknown")
              )}
            </dd>
          </div>

          <div className="status-item">
            <dt>{t("safety.highPerfPlan")}</dt>
            <dd>
              {safety.high_performance_plan_id ? (
                <span className="badge badge-ok">{t("safety.highPerfAvailable")}</span>
              ) : (
                <span className="badge badge-warn">{t("safety.highPerfMissing")}</span>
              )}
            </dd>
          </div>

          <div className="status-item">
            <dt>{t("safety.journalStatus")}</dt>
            <dd>
              {safety.journal_error ? (
                <span className="badge badge-err">{t("safety.journalCorrupt")}</span>
              ) : safety.pending_journal_entries.length === 0 ? (
                <span className="badge badge-ok">{t("safety.journalClean")}</span>
              ) : (
                <span className="badge badge-warn">
                  {t("safety.journalPendingCount", {
                    count: safety.pending_journal_entries.length,
                  })}
                </span>
              )}
            </dd>
          </div>
        </dl>

        {safety.journal_error && (
          <p className="error-banner" role="alert">
            {t("safety.journalCorruptDetail", {
              error: sanitizeDisplayText(safety.journal_error),
            })}
          </p>
        )}

        <p className="note-muted mono-text">
          {t("safety.journalPathLabel")}: {safety.journal_path}
        </p>

        <div className="subsection">
          <h3 className="subsection-title">{t("safety.controlsHeading")}</h3>
          <div className="controls-row">
            <div className="control-field">
              <label className="field-label" htmlFor="safety-priority-select">
                {t("safety.priorityLabel")}
              </label>
              <select
                id="safety-priority-select"
                className="select-input"
                disabled={saving}
                value={safety.process_priority}
                onChange={(e) =>
                  void updateSettings(
                    safety.switch_power_plan,
                    safety.switch_power_plan_on_battery,
                    e.target.value as ProcessPriority,
                    safety.dry_run,
                  )
                }
              >
                <option value="normal">{t("safety.priority.normal")}</option>
                <option value="above_normal">
                  {t("safety.priority.above_normal")}
                </option>
                <option value="high">{t("safety.priority.high")}</option>
              </select>
            </div>

            <div className="checkbox-group">
              <label className="checkbox-row">
                <input
                  type="checkbox"
                  disabled={saving}
                  checked={safety.switch_power_plan}
                  onChange={(e) =>
                    void updateSettings(
                      e.target.checked,
                      safety.switch_power_plan_on_battery,
                      safety.process_priority,
                      safety.dry_run,
                    )
                  }
                />
                <span>{t("safety.switchPlanLabel")}</span>
              </label>

              <label className="checkbox-row">
                <input
                  type="checkbox"
                  disabled={saving || !safety.switch_power_plan}
                  checked={safety.switch_power_plan_on_battery}
                  onChange={(e) =>
                    void updateSettings(
                      safety.switch_power_plan,
                      e.target.checked,
                      safety.process_priority,
                      safety.dry_run,
                    )
                  }
                />
                <span>{t("safety.switchPlanOnBatteryLabel")}</span>
              </label>

              <label className="checkbox-row">
                <input
                  type="checkbox"
                  disabled={saving || engineActive}
                  title={engineActive ? t("safety.dryRunLockedWhileRunning") : undefined}
                  checked={safety.dry_run}
                  onChange={(e) =>
                    void updateSettings(
                      safety.switch_power_plan,
                      safety.switch_power_plan_on_battery,
                      safety.process_priority,
                      e.target.checked,
                    )
                  }
                />
                <span>
                  {t("safety.dryRunLabel")}
                  {engineActive ? ` (${t("safety.dryRunLockedWhileRunning")})` : ""}
                </span>
              </label>
            </div>
          </div>

          <p className="note-muted">{t("safety.priorityRealtimeNote")}</p>
          {safety.can_elevate_process_priority === false && (
            <p className="note-muted" role="note">
              {t("safety.priorityUnprivilegedNote")}
            </p>
          )}
        </div>

        {safety.pending_journal_entries.length > 0 && (
          <div className="subsection">
            <h3 className="subsection-title">{t("safety.pendingEntriesHeading")}</h3>
            <ul className="journal-list">
              {safety.pending_journal_entries.map((entry) => (
                <li key={entry.id} className="mono-text">
                  {formatJournalEntry(entry, t)}
                </li>
              ))}
            </ul>
          </div>
        )}

        {combinedWarnings.length > 0 && (
          <div className="subsection">
            <h3 className="subsection-title">{t("safety.warningsHeading")}</h3>
            <ul className="warning-list">
              {combinedWarnings.map((w, idx) => (
                <li key={`${w.code}-${idx}`}>{formatSafetyWarning(w, t)}</li>
              ))}
            </ul>
          </div>
        )}

        {safety.dry_run_log.length > 0 && (
          <div className="subsection">
            <div className="card-header-row">
              <h3 className="subsection-title">{t("safety.dryRunLogHeading")}</h3>
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                onClick={() => void handleClearDryRunLog()}
              >
                <Trash2 size={13} aria-hidden="true" />
                {t("safety.clearDryRunLog")}
              </button>
            </div>
            <div
              className="dry-run-log"
              tabIndex={0}
              role="region"
              aria-label={t("safety.dryRunLogHeading")}
            >
              {safety.dry_run_log.map((rec, idx) => (
                <div key={`${rec.timestamp_unix_ms}-${idx}`} className="log-line">
                  {formatDryRunRecord(rec, t)}
                </div>
              ))}
            </div>
          </div>
        )}
      </div>
      </div>
    </section>
  );
}
