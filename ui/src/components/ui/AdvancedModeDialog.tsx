import { AlertTriangle, ShieldAlert } from "lucide-react";
import { useEffect, useRef } from "react";
import { useTranslation } from "react-i18next";

import { OrbiMascot } from "./OrbiMascot";

interface AdvancedModeDialogProps {
  open: boolean;
  onCancel: () => void;
  onConfirm: () => void;
}

/**
 * Confirmation alert dialog shown before switching from Simple Mode to Advanced Mode.
 */
export function AdvancedModeDialog({
  open,
  onCancel,
  onConfirm,
}: AdvancedModeDialogProps) {
  const { t } = useTranslation();
  const dialogRef = useRef<HTMLDivElement | null>(null);
  const cancelBtnRef = useRef<HTMLButtonElement | null>(null);

  useEffect(() => {
    if (!open) return;
    const prevFocus = document.activeElement as HTMLElement | null;
    cancelBtnRef.current?.focus();

    const handleKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") {
        ev.preventDefault();
        onCancel();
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
  }, [open, onCancel]);

  if (!open) {
    return null;
  }

  return (
    <div
      className="wizard-backdrop"
      role="presentation"
      onClick={(ev) => {
        if (ev.target === ev.currentTarget) {
          onCancel();
        }
      }}
    >
      <div
        ref={dialogRef}
        className="wizard-dialog adv-warning-dialog"
        role="alertdialog"
        aria-modal="true"
        aria-labelledby="adv-warning-title"
        aria-describedby="adv-warning-desc"
        tabIndex={-1}
      >
        <div className="card-body adv-warning-body">
          <div className="adv-warning-hero">
            <OrbiMascot variant="warn" size={64} />
            <span className="badge badge-warn">
              <AlertTriangle size={12} aria-hidden="true" />
              {t("advancedWarning.badge")}
            </span>
            <h2 id="adv-warning-title" className="adv-warning-title">
              {t("advancedWarning.title")}
            </h2>
            <p id="adv-warning-desc" className="card-muted adv-warning-desc">
              {t("advancedWarning.description")}
            </p>
          </div>

          <div className="warning-banner">
            <ul className="warning-list adv-warning-list">
              <li>{t("advancedWarning.bulletPerformance")}</li>
              <li>{t("advancedWarning.bulletSystem")}</li>
              <li>{t("advancedWarning.bulletRevert")}</li>
            </ul>
          </div>

          <div className="adv-warning-actions">
            <button
              ref={cancelBtnRef}
              type="button"
              className="btn btn-secondary"
              onClick={onCancel}
            >
              {t("advancedWarning.cancelButton")}
            </button>
            <button
              type="button"
              className="btn btn-primary"
              onClick={onConfirm}
            >
              <ShieldAlert size={14} aria-hidden="true" />
              {t("advancedWarning.confirmButton")}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
