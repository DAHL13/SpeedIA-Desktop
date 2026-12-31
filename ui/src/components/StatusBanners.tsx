import { AlertTriangle, CheckCircle2, Square } from "lucide-react";
import { useTranslation } from "react-i18next";

import type { SafetyWarning, SystemSafetySnapshot } from "../types/speedia";
import { sanitizeDisplayText } from "../utils/format";
import {
  formatRestoredActionSummary,
  formatSafetyWarning,
} from "../utils/localize";
import type { ActiveModifiedPowerPlan } from "../utils/safety";
import { DirectoryPermissionsBanner } from "./DirectoryPermissionsBanner";

interface StatusBannersProps {
  engineActive: boolean;
  activeEndpoint: string | null;
  modifiedPowerPlan: ActiveModifiedPowerPlan | null;
  safety: SystemSafetySnapshot | null;
  trayStartNote: boolean;
  dirWarningsDismissed: boolean;
  directoryPermissionWarnings: SafetyWarning[];
  quarantineNotices: string[];
  onStopEngine: () => void;
  onDismissRecovery: () => void;
  onDismissTrayStartNote: () => void;
  onDismissDirWarnings: () => void;
  onDismissQuarantine: () => void;
}

export function StatusBanners({
  engineActive,
  activeEndpoint,
  modifiedPowerPlan,
  safety,
  trayStartNote,
  dirWarningsDismissed,
  directoryPermissionWarnings,
  quarantineNotices,
  onStopEngine,
  onDismissRecovery,
  onDismissTrayStartNote,
  onDismissDirWarnings,
  onDismissQuarantine,
}: StatusBannersProps) {
  const { t } = useTranslation();

  return (
    <>
      {(engineActive || modifiedPowerPlan !== null) && (
        <section className="active-session-banner" role="status">
          <div className="recovery-banner-header">
            <div className="badge-row">
              {engineActive && (
                <span className="badge badge-ok">
                  <CheckCircle2 size={12} aria-hidden="true" />
                  {activeEndpoint
                    ? t("safety.activeBannerEngineEndpoint", {
                        endpoint: sanitizeDisplayText(activeEndpoint),
                      })
                    : t("safety.activeBannerEngineActive")}
                </span>
              )}
              {modifiedPowerPlan !== null && (
                <span className="badge badge-warn">
                  <AlertTriangle size={12} aria-hidden="true" />
                  {t("safety.activeBannerPowerModifiedBadge", {
                    plan: sanitizeDisplayText(modifiedPowerPlan.appliedName),
                  })}
                </span>
              )}
            </div>
            {engineActive && (
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                onClick={onStopEngine}
              >
                <Square size={13} aria-hidden="true" />
                {t("engine.stop")}
              </button>
            )}
          </div>
          {engineActive && safety?.supports_tray && (
            <p className="recovery-banner-body">
              {t("safety.activeBannerTrayNote")}
            </p>
          )}
          {modifiedPowerPlan !== null && (
            <p className="recovery-banner-body">
              {t("safety.activeBannerPowerModifiedNote", {
                applied: sanitizeDisplayText(modifiedPowerPlan.appliedName),
                original: sanitizeDisplayText(modifiedPowerPlan.originalName),
              })}
            </p>
          )}
        </section>
      )}

      {safety?.last_recovery?.found_pending_entries &&
        !safety.recovery_dismissed && (
          <section className="recovery-banner" role="alert">
            <div className="recovery-banner-header">
              <strong className="inline-flex items-center gap-2">
                <AlertTriangle size={16} aria-hidden="true" />
                {safety.last_recovery.journal_error
                  ? t("recovery.corruptTitle")
                  : t("recovery.title")}
              </strong>
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                onClick={onDismissRecovery}
              >
                {t("recovery.dismiss")}
              </button>
            </div>
            <p className="recovery-banner-body">
              {safety.last_recovery.journal_error
                ? t("recovery.corruptMessage", {
                    error: sanitizeDisplayText(
                      safety.last_recovery.journal_error,
                    ),
                  })
                : safety.last_recovery.dry_run
                  ? t("recovery.dryRunMessage")
                  : safety.last_recovery.recovered
                    ? t("recovery.recoveredMessage")
                    : t("recovery.pendingMessage")}
            </p>
            {safety.last_recovery.restored_actions.length > 0 && (
              <ul className="warning-list">
                {safety.last_recovery.restored_actions.map((act, idx) => (
                  <li key={`${act.kind}-${idx}`}>
                    {formatRestoredActionSummary(act, t)}
                  </li>
                ))}
              </ul>
            )}
            {safety.last_recovery.warnings.length > 0 && (
              <ul className="warning-list">
                {safety.last_recovery.warnings.map((w, idx) => (
                  <li key={`${w.code}-${idx}`}>
                    {formatSafetyWarning(w, t)}
                  </li>
                ))}
              </ul>
            )}
          </section>
        )}

      {trayStartNote && (
        <section className="warning-banner" role="status">
          <div className="recovery-banner-header">
            <span>{t("recovery.trayStartNotice")}</span>
            <button
              type="button"
              className="btn btn-secondary"
              onClick={onDismissTrayStartNote}
            >
              {t("recovery.dismiss")}
            </button>
          </div>
        </section>
      )}

      {!dirWarningsDismissed && (
        <DirectoryPermissionsBanner
          warnings={directoryPermissionWarnings}
          onDismiss={onDismissDirWarnings}
        />
      )}

      {quarantineNotices.length > 0 &&
        (() => {
          const isNewerNotice = (n: string) =>
            n.includes("created by a newer version of SpeedIA");
          const allNewer = quarantineNotices.every(isNewerNotice);
          const someNewer = quarantineNotices.some(isNewerNotice);
          const titleKey = allNewer
            ? "recovery.newerSchemaTitle"
            : someNewer
              ? "recovery.stateNoticesTitle"
              : "recovery.quarantineTitle";
          const messageKey = allNewer
            ? "recovery.newerSchemaMessage"
            : someNewer
              ? "recovery.stateNoticesMessage"
              : "recovery.quarantineMessage";
          return (
            <section className="warning-banner" role="alert">
              <div className="recovery-banner-header">
                <strong>{t(titleKey)}</strong>
                <button
                  type="button"
                  className="btn btn-secondary"
                  onClick={onDismissQuarantine}
                >
                  {t("recovery.dismiss")}
                </button>
              </div>
              <p className="recovery-banner-body">{t(messageKey)}</p>
              <ul className="warning-list">
                {quarantineNotices.map((notice, idx) => (
                  <li key={`q-${idx}`}>{sanitizeDisplayText(notice)}</li>
                ))}
              </ul>
            </section>
          );
        })()}
    </>
  );
}
