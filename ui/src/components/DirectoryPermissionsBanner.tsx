import { AlertTriangle } from "lucide-react";
import { useTranslation } from "react-i18next";

import type { SafetyWarning } from "../types/speedia";
import { sanitizeDisplayText } from "../utils/format";

interface DirectoryPermissionsBannerProps {
  warnings: SafetyWarning[];
  onDismiss: () => void;
}

export function DirectoryPermissionsBanner({
  warnings,
  onDismiss,
}: DirectoryPermissionsBannerProps) {
  const { t } = useTranslation();

  if (warnings.length === 0) {
    return null;
  }

  return (
    <section className="warning-banner" role="alert">
      <div className="recovery-banner-header">
        <strong className="inline-flex items-center gap-2">
          <AlertTriangle size={16} aria-hidden="true" />
          {t("recovery.dirPermissionsTitle")}
        </strong>
        <button
          type="button"
          className="btn btn-secondary btn-sm"
          onClick={onDismiss}
        >
          {t("recovery.dismiss")}
        </button>
      </div>
      <p className="recovery-banner-body">
        {t("recovery.dirPermissionsMessage")}
      </p>
      <ul className="warning-list">
        {warnings.map((warning, idx) => (
          <li key={`dp-${idx}`} className="mono-text">
            {sanitizeDisplayText(warning.message)}
          </li>
        ))}
      </ul>
    </section>
  );
}
