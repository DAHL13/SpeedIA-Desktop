import { useTranslation } from "react-i18next";

import type { ModelSizeRecommendation } from "../types/speedia";
import { formatBytes } from "../utils/format";

interface ModelSizeGuidanceProps {
  recommendation?: ModelSizeRecommendation | null;
}

/**
 * Deterministic, hardware-based model file-size guidance shown when no models
 * are present (Decision D37). Contains no concrete model names, links, or network calls.
 */
export function ModelSizeGuidance({
  recommendation = null,
}: ModelSizeGuidanceProps) {
  const { t } = useTranslation();

  if (!recommendation) {
    return null;
  }

  const hasRange =
    recommendation.status === "recommended" &&
    recommendation.recommended_min_bytes !== null &&
    recommendation.recommended_max_bytes !== null;

  return (
    <div className="engine-onboarding-box stack-sm" role="region" aria-label={t("guidance.heading")}>
      <strong className="subsection-title">{t("guidance.heading")}</strong>

      {hasRange ? (
        <div className="stack-sm">
          <p className="note-muted">
            {recommendation.has_dedicated_gpu
              ? t("guidance.dedicatedGpuRange", {
                  min: formatBytes(recommendation.recommended_min_bytes ?? 0),
                  max: formatBytes(recommendation.recommended_max_bytes ?? 0),
                })
              : t("guidance.ramRange", {
                  min: formatBytes(recommendation.recommended_min_bytes ?? 0),
                  max: formatBytes(recommendation.recommended_max_bytes ?? 0),
                })}
          </p>

          {recommendation.has_dedicated_gpu &&
            recommendation.max_with_ram_offload_bytes !== null &&
            recommendation.max_with_ram_offload_bytes >
              (recommendation.recommended_max_bytes ?? 0) && (
              <p className="note-muted">
                {t("guidance.dedicatedGpuOffloadNote", {
                  maxOffload: formatBytes(
                    recommendation.max_with_ram_offload_bytes,
                  ),
                })}
              </p>
            )}

          {recommendation.integrated_gpu_shared_memory && (
            <p className="note-muted">{t("guidance.integratedGpuNote")}</p>
          )}
        </div>
      ) : recommendation.status === "insufficient_memory" ? (
        <p className="note-muted">{t("guidance.insufficientMemory")}</p>
      ) : (
        <p className="note-muted">{t("guidance.memoryUnknown")}</p>
      )}

      <p className="note-muted">{t("guidance.quantizationExplanation")}</p>
      <p className="note-muted">{t("guidance.disclaimer")}</p>
    </div>
  );
}
