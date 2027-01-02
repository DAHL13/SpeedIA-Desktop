import {
  AlertTriangle,
  Check,
  Copy,
  Save,
  Share2,
  X,
} from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import type { BenchReportExportResponse } from "../../types/speedia";
import { sanitizeDisplayText } from "../../utils/format";
import { formatUserError } from "../../utils/localize";
import { formatDeltaPercent, formatTokensPerSec } from "../../utils/tuner";
import { Spinner } from "./spinner";

export const BENCH_REPORT_ISSUE_URL =
  "https://github.com/DAHL13/SpeedIA-Desktop/issues/new?template=bench_report.yml";

interface ShareBenchReportDialogProps {
  open: boolean;
  loading: boolean;
  data: BenchReportExportResponse | null;
  error: string | null;
  savedPath: string | null;
  onClose: () => void;
  onSaveFile: () => Promise<void>;
}

/**
 * Accessible modal letting the user inspect the exact `speedia.bench_report.v1` JSON
 * before copying or saving it locally (zero automatic network uploads).
 */
export function ShareBenchReportDialog({
  open,
  loading,
  data,
  error,
  savedPath,
  onClose,
  onSaveFile,
}: ShareBenchReportDialogProps) {
  const { t } = useTranslation();
  const dialogRef = useRef<HTMLDivElement | null>(null);
  const closeBtnRef = useRef<HTMLButtonElement | null>(null);
  const [statusMessage, setStatusMessage] = useState<string | null>(null);
  const [copiedKind, setCopiedKind] = useState<"json" | "url" | null>(null);

  useEffect(() => {
    if (!open) {
      setStatusMessage(null);
      setCopiedKind(null);
      return;
    }
    const prevFocus = document.activeElement as HTMLElement | null;
    closeBtnRef.current?.focus();

    const handleKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") {
        ev.preventDefault();
        onClose();
        return;
      }
      if (ev.key === "Tab" && dialogRef.current) {
        const focusables = dialogRef.current.querySelectorAll<HTMLElement>(
          'button:not([disabled]), [tabindex]:not([tabindex="-1"])',
        );
        if (focusables.length === 0) return;
        const first = focusables[0];
        const last = focusables[focusables.length - 1];
        if (ev.shiftKey && document.activeElement === first) {
          ev.preventDefault();
          last.focus();
        } else if (!ev.shiftKey && document.activeElement === last) {
          ev.preventDefault();
          first.focus();
        }
      }
    };

    window.addEventListener("keydown", handleKeyDown);
    return () => {
      window.removeEventListener("keydown", handleKeyDown);
      prevFocus?.focus?.();
    };
  }, [open, onClose]);

  useEffect(() => {
    if (savedPath) {
      setStatusMessage(
        t("tuner.shareReport.savedNotice", {
          path: sanitizeDisplayText(savedPath),
        }),
      );
    }
  }, [savedPath, t]);

  if (!open) {
    return null;
  }

  const handleCopyText = async (text: string, kind: "json" | "url") => {
    try {
      await navigator.clipboard.writeText(text);
      setCopiedKind(kind);
      setStatusMessage(
        kind === "json"
          ? t("tuner.shareReport.copiedJsonNotice")
          : t("tuner.shareReport.copiedUrlNotice"),
      );
    } catch {
      setCopiedKind(null);
      setStatusMessage(t("tuner.shareReport.copyFailedNotice"));
    }
  };

  const report = data?.report ?? null;
  const showThrottlingWarn = Boolean(report?.workload.throttlingDetected);
  const showBatteryWarn = report?.hardware.powerState === "battery";

  return (
    <div
      className="wizard-backdrop"
      role="presentation"
      onClick={(ev) => {
        if (ev.target === ev.currentTarget) {
          onClose();
        }
      }}
    >
      <div
        ref={dialogRef}
        className="wizard-dialog share-bench-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby="share-bench-report-title"
        aria-describedby="share-bench-report-desc"
        tabIndex={-1}
      >
        <div className="card-header-row">
          <div className="card-title-row">
            <span className="section-icon-box" aria-hidden="true">
              <Share2 size={16} />
            </span>
            <div className="card-title-text">
              <h2 id="share-bench-report-title" className="card-title">
                {t("tuner.shareReport.title")}
              </h2>
              <p id="share-bench-report-desc" className="card-muted">
                {t("tuner.shareReport.description")}
              </p>
            </div>
          </div>
          <button
            ref={closeBtnRef}
            type="button"
            className="btn btn-secondary btn-sm"
            onClick={onClose}
            aria-label={t("tuner.shareReport.closeAria")}
          >
            <X size={14} aria-hidden="true" />
            {t("tuner.shareReport.closeButton")}
          </button>
        </div>

        <div className="card-body stack-sm">
          {loading && (
            <p className="note-muted inline-flex items-center gap-2">
              <Spinner size={15} />
              {t("tuner.shareReport.loading")}
            </p>
          )}

          {error && (
            <p className="error-banner" role="alert">
              {formatUserError(error, t)}
            </p>
          )}

          {report && data && (
            <>
              {(showThrottlingWarn || showBatteryWarn) && (
                <div className="warning-banner" role="status">
                  <div className="inline-flex items-center gap-2 font-semibold">
                    <AlertTriangle size={15} aria-hidden="true" />
                    <span>{t("tuner.shareReport.qualityWarningTitle")}</span>
                  </div>
                  <ul className="warning-list">
                    {showThrottlingWarn && (
                      <li>{t("tuner.shareReport.throttlingWarning")}</li>
                    )}
                    {showBatteryWarn && (
                      <li>{t("tuner.shareReport.batteryWarning")}</li>
                    )}
                  </ul>
                </div>
              )}

              <dl className="bench-report-summary-grid">
                <div className="status-item">
                  <dt>{t("tuner.shareReport.summaryModel")}</dt>
                  <dd className="mono-text">
                    {sanitizeDisplayText(
                      `${report.model.name} (${report.model.quantization})`,
                    )}
                  </dd>
                </div>
                <div className="status-item">
                  <dt>{t("tuner.shareReport.summaryHardware")}</dt>
                  <dd>
                    {sanitizeDisplayText(
                      [
                        report.hardware.profile.cpuModel,
                        report.hardware.gpuName,
                      ]
                        .filter(Boolean)
                        .join(" · ") || report.hardware.osFamily,
                    )}
                  </dd>
                </div>
                <div className="status-item">
                  <dt>{t("tuner.shareReport.summaryRam")}</dt>
                  <dd className="mono-text">
                    {t("tuner.shareReport.summaryRamValue", {
                      ramGb: report.hardware.profile.ramGb.toFixed(1),
                    })}
                  </dd>
                </div>
                <div className="status-item">
                  <dt>{t("tuner.shareReport.summarySpeeds")}</dt>
                  <dd className="mono-text">
                    {report.results.tgDeltaVsDefaultsPercent != null
                      ? t("tuner.shareReport.summarySpeedsWithDelta", {
                          tg: formatTokensPerSec(report.results.chosenTgTps),
                          pp: formatTokensPerSec(report.results.chosenPpTps),
                          delta: formatDeltaPercent(
                            report.results.tgDeltaVsDefaultsPercent,
                          ),
                        })
                      : t("tuner.shareReport.summarySpeedsPlain", {
                          tg: formatTokensPerSec(report.results.chosenTgTps),
                          pp: formatTokensPerSec(report.results.chosenPpTps),
                        })}
                  </dd>
                </div>
              </dl>

              <p className="note-muted">{t("tuner.shareReport.privacyNote")}</p>

              <pre
                className="bench-report-json-preview mono-text"
                tabIndex={0}
                role="region"
                aria-label={t("tuner.shareReport.jsonPreviewAria")}
              >
                <code>{data.json}</code>
              </pre>

              <div className="engine-actions-bar">
                <button
                  type="button"
                  className="btn btn-primary"
                  onClick={() => void handleCopyText(data.json, "json")}
                >
                  {copiedKind === "json" ? (
                    <Check size={14} aria-hidden="true" />
                  ) : (
                    <Copy size={14} aria-hidden="true" />
                  )}
                  {copiedKind === "json"
                    ? t("tuner.shareReport.copiedJsonButton")
                    : t("tuner.shareReport.copyJsonButton")}
                </button>
                <button
                  type="button"
                  className="btn btn-secondary"
                  onClick={() => void onSaveFile()}
                >
                  <Save size={14} aria-hidden="true" />
                  {t("tuner.shareReport.saveJsonButton")}
                </button>
              </div>

              <div className="bench-report-submit-box">
                <p className="note-muted">
                  {t("tuner.shareReport.githubSubmitHint")}
                </p>
                <div className="bench-report-url-row">
                  <code className="bench-report-url-box mono-text">
                    {BENCH_REPORT_ISSUE_URL}
                  </code>
                  <button
                    type="button"
                    className="btn btn-secondary btn-sm"
                    onClick={() =>
                      void handleCopyText(BENCH_REPORT_ISSUE_URL, "url")
                    }
                  >
                    {copiedKind === "url" ? (
                      <Check size={13} aria-hidden="true" />
                    ) : (
                      <Copy size={13} aria-hidden="true" />
                    )}
                    {copiedKind === "url"
                      ? t("tuner.shareReport.copiedUrlButton")
                      : t("tuner.shareReport.copyUrlButton")}
                  </button>
                </div>
              </div>
            </>
          )}

          {statusMessage && (
            <p className="note-muted" role="status" aria-live="polite">
              {statusMessage}
            </p>
          )}
        </div>
      </div>
    </div>
  );
}
