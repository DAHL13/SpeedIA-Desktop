import { AlertTriangle, CheckCircle2, XCircle } from "lucide-react";
import { useMemo } from "react";
import { useTranslation } from "react-i18next";

import type {
  ModelSizeRecommendation,
  OllamaDiscoveryInfo,
  PlanModelResponse,
  SizeFitEstimate,
  TunerRuntimeSnapshot,
} from "../../types/speedia";
import {
  formatBytes,
  formatTokens,
  sanitizeDisplayText,
} from "../../utils/format";
import {
  formatPlanAlternativeLabel,
  formatPlanWarning,
  formatUserError,
} from "../../utils/localize";
import { ModelExplorerPanel } from "../ModelExplorerPanel";
import { ModelSizeGuidance } from "../ModelSizeGuidance";
import type { SimpleModelExplorerProps } from "../SimpleModePanel";
import { fitBadgeClass, sizeFitBadgeClass, sizeFitLabelKey } from "./helpers";

interface ModelStepProps {
  isOllama: boolean;
  ollamaInfo: OllamaDiscoveryInfo | null;
  ollamaPort: string;
  onOllamaPortChange?: (port: string) => void;
  ollamaModel: string;
  onOllamaModelChange?: (model: string) => void;
  sizeRecommendation: ModelSizeRecommendation | null;
  modelPath: string;
  onModelPathChange: (path: string) => void;
  onBrowseModel: () => Promise<void>;
  onAnalyzeModel: () => Promise<void>;
  plannerLoading: boolean;
  plannerError: string | null;
  plannerResult: PlanModelResponse | null;
  modelExplorer?: SimpleModelExplorerProps;
  busyAction: boolean;
  tunerSnapshot: TunerRuntimeSnapshot | null;
}

export function ModelStep({
  isOllama,
  ollamaInfo,
  ollamaPort,
  onOllamaPortChange,
  ollamaModel,
  onOllamaModelChange,
  sizeRecommendation,
  modelPath,
  onModelPathChange,
  onBrowseModel,
  onAnalyzeModel,
  plannerLoading,
  plannerError,
  plannerResult,
  modelExplorer,
  busyAction,
  tunerSnapshot,
}: ModelStepProps) {
  const { t } = useTranslation();

  const selectedOllamaModelInfo = useMemo(
    () =>
      ollamaInfo?.models.find((m) => m.name === ollamaModel.trim()) ?? null,
    [ollamaInfo, ollamaModel],
  );
  const selectedOllamaFitEstimate: SizeFitEstimate =
    selectedOllamaModelInfo?.size_fit_estimate ?? "unknown";

  if (isOllama) {
    return (
      <section className="card" aria-labelledby="simple-step1-heading">
        <div className="card-header-row">
          <div className="card-title-row">
            <span className="step-num-badge" aria-hidden="true">
              1
            </span>
            <div className="card-title-text">
              <h2
                id="simple-step1-heading"
                className="card-title step-card-title"
              >
                {t("ollama.step1Heading")}
              </h2>
              <p className="card-muted">{t("ollama.step1Description")}</p>
            </div>
          </div>
          {ollamaInfo?.server_running && (
            <span className="badge badge-ok">
              <CheckCircle2 size={12} aria-hidden="true" />
              {t("ollama.serverRunningBadge")}
            </span>
          )}
        </div>

        <div className="card-body stack-sm">
          <div className="controls-row">
            <div className="control-field control-grow">
              <label
                className="field-label"
                htmlFor="simple-ollama-model-select"
              >
                {t("ollama.modelSelectLabel")}
              </label>
              <select
                id="simple-ollama-model-select"
                className="select-input"
                value={
                  ollamaInfo?.models.some((m) => m.name === ollamaModel)
                    ? ollamaModel
                    : ""
                }
                onChange={(e) => onOllamaModelChange?.(e.target.value)}
              >
                <option value="">{t("ollama.modelNoneOption")}</option>
                {(ollamaInfo?.models ?? []).map((model) => {
                  const est: SizeFitEstimate =
                    model.size_fit_estimate ?? "unknown";
                  return (
                    <option key={model.name} value={model.name}>
                      {sanitizeDisplayText(model.name)}
                      {model.size_bytes
                        ? ` (${formatBytes(model.size_bytes)})`
                        : ""}
                      {` — ${t(sizeFitLabelKey(est))}`}
                    </option>
                  );
                })}
              </select>
            </div>

            <div className="control-field">
              <label className="field-label" htmlFor="simple-ollama-port">
                {t("ollama.portLabel")}
              </label>
              <input
                id="simple-ollama-port"
                type="number"
                min={1}
                max={65535}
                className="text-input"
                value={ollamaPort}
                onChange={(e) => onOllamaPortChange?.(e.target.value)}
              />
            </div>
          </div>

          <div className="form-row">
            <label className="field-label" htmlFor="simple-ollama-model-input">
              {t("ollama.modelCustomLabel")}
            </label>
            <input
              id="simple-ollama-model-input"
              type="text"
              className="text-input"
              value={ollamaModel}
              placeholder={t("ollama.modelCustomPlaceholder")}
              onChange={(e) => onOllamaModelChange?.(e.target.value)}
            />
          </div>

          {ollamaModel.trim().length > 0 && (
            <div className="stack-sm">
              <div className="badge-row">
                <span className="note-muted">
                  {t("ollama.sizeEstimateLabel")}:
                </span>
                <span className={sizeFitBadgeClass(selectedOllamaFitEstimate)}>
                  {t(sizeFitLabelKey(selectedOllamaFitEstimate))}
                </span>
              </div>
              {selectedOllamaFitEstimate === "unknown" && (
                <p className="note-muted">
                  {t("ollama.sizeEstimateUnknownNote")}
                </p>
              )}
            </div>
          )}

          {(!ollamaInfo || ollamaInfo.models.length === 0) && (
            <div className="stack-sm">
              <p className="note-muted">{t("ollama.noLocalModelsHint")}</p>
              <ModelSizeGuidance recommendation={sizeRecommendation} />
            </div>
          )}
        </div>
      </section>
    );
  }

  return (
    <section className="card" aria-labelledby="simple-step1-heading">
      <div className="card-header-row">
        <div className="card-title-row">
          <span className="step-num-badge" aria-hidden="true">
            1
          </span>
          <div className="card-title-text">
            <h2
              id="simple-step1-heading"
              className="card-title step-card-title"
            >
              {t("simple.step1Heading")}
            </h2>
            <p className="card-muted">{t("simple.step1Description")}</p>
          </div>
        </div>
        {plannerResult && (
          <span className={fitBadgeClass(plannerResult.plan.status)}>
            {plannerResult.plan.status === "fits" && (
              <CheckCircle2 size={12} aria-hidden="true" />
            )}
            {plannerResult.plan.status === "fits_tight" && (
              <AlertTriangle size={12} aria-hidden="true" />
            )}
            {plannerResult.plan.status === "does_not_fit" && (
              <XCircle size={12} aria-hidden="true" />
            )}
            {t(`planner.verdict.${plannerResult.plan.status}`)}
          </span>
        )}
      </div>

      <div className="card-body stack-sm">
        {modelExplorer && (
          <ModelExplorerPanel
            embedded
            scanResult={modelExplorer.scanResult}
            scanning={modelExplorer.scanning}
            errorMsg={modelExplorer.errorMsg}
            selectedModelPath={modelPath}
            busyAction={busyAction}
            tunerRunning={tunerSnapshot?.state === "running"}
            sizeRecommendation={sizeRecommendation}
            onAddFolder={modelExplorer.onAddFolder}
            onRemoveFolder={modelExplorer.onRemoveFolder}
            onRescan={modelExplorer.onRescan}
            onSelectModel={modelExplorer.onSelectModel}
            onOptimizeModel={modelExplorer.onOptimizeModel}
            onLaunchModel={modelExplorer.onLaunchModel}
          />
        )}

        {!modelExplorer && modelPath.trim().length === 0 && (
          <ModelSizeGuidance recommendation={sizeRecommendation} />
        )}

        <div className={modelExplorer ? "subsection" : ""}>
          {modelExplorer && (
            <label className="field-label" htmlFor="simple-model-input">
              {t("simple.singleFileFallbackLabel")}
            </label>
          )}
          <div className="path-input-group simple-model-row">
            <input
              id="simple-model-input"
              type="text"
              className="text-input"
              aria-label={t("planner.pathLabel")}
              value={modelPath}
              onChange={(e) => onModelPathChange(e.target.value)}
              placeholder={t("planner.pathPlaceholder")}
            />
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => void onBrowseModel()}
            >
              {t("planner.chooseFile")}
            </button>
            <button
              type="button"
              className="btn btn-secondary"
              disabled={plannerLoading || modelPath.trim().length === 0}
              onClick={() => void onAnalyzeModel()}
            >
              {plannerLoading ? t("planner.analyzing") : t("planner.analyze")}
            </button>
          </div>
        </div>

        {plannerError && (
          <p className="error-banner" role="alert">
            {t("planner.error")} {formatUserError(plannerError, t)}
          </p>
        )}

        {plannerResult && (
          <div className="stack-sm">
            <div className="simple-model-summary">
              <span>
                <strong>
                  {sanitizeDisplayText(
                    plannerResult.model.metadata.name ??
                      plannerResult.model.metadata.architecture,
                  )}
                </strong>{" "}
                ({formatBytes(plannerResult.model.file_size_bytes)})
              </span>
              <span className="muted-inline">
                {t("planner.maxContext")}:{" "}
                {formatTokens(plannerResult.plan.max_context_tokens)}
              </span>
              {plannerResult.plan.status === "does_not_fit" && (
                <span className="simple-fit-advice">
                  {t("simple.modelDoesNotFitAdvice")}
                </span>
              )}
              {plannerResult.plan.status === "fits_tight" && (
                <span className="simple-fit-advice">
                  {t("simple.modelTightAdvice")}
                </span>
              )}
            </div>

            {plannerResult.plan.warnings.length > 0 && (
              <ul className="warning-list">
                {plannerResult.plan.warnings.map((w, idx) => (
                  <li key={`${w.code}-${idx}`}>{formatPlanWarning(w, t)}</li>
                ))}
              </ul>
            )}

            {plannerResult.plan.status !== "fits" &&
              plannerResult.plan.alternatives.length > 0 && (
                <div className="subsection">
                  <h3 className="subsection-title">
                    {t("simple.alternativesSuggestionHeading")}
                  </h3>
                  <ul className="alt-list">
                    {plannerResult.plan.alternatives.map((alt, idx) => (
                      <li key={`${alt.kind}-${idx}`} className="alt-item">
                        <div className="alt-main">
                          <span
                            className={
                              alt.fits ? "badge badge-ok" : "badge badge-err"
                            }
                          >
                            {alt.fits
                              ? t("planner.altFits")
                              : t("planner.altNoFit")}
                          </span>
                          <strong>{t(`planner.altKind.${alt.kind}`)}</strong>
                          <span className="muted-inline">
                            {formatPlanAlternativeLabel(alt, t)}
                          </span>
                        </div>
                        <div className="alt-meta">
                          <span>
                            {t("planner.altRamVram", {
                              ram: formatBytes(
                                alt.estimated_ram_required_bytes,
                              ),
                            })}
                          </span>
                          {alt.estimated_vram_required_bytes !== null && (
                            <span>
                              {t("planner.altVram", {
                                vram: formatBytes(
                                  alt.estimated_vram_required_bytes,
                                ),
                              })}
                            </span>
                          )}
                        </div>
                      </li>
                    ))}
                  </ul>
                </div>
              )}
          </div>
        )}
      </div>
    </section>
  );
}
