import { AlertTriangle, CheckCircle2, HardDrive, XCircle } from "lucide-react";
import { useTranslation } from "react-i18next";

import type {
  FitStatus,
  KvCacheType,
  PlanModelResponse,
} from "../types/speedia";
import {
  formatBytes,
  formatPercent,
  formatQuantization,
  formatTokens,
} from "../utils/format";
import {
  formatPlanAlternativeLabel,
  formatPlanWarning,
  formatUserError,
} from "../utils/localize";

export type PlannerState =
  | { kind: "idle" }
  | { kind: "loading" }
  | { kind: "ready"; data: PlanModelResponse }
  | { kind: "error"; message: string };

export const CONTEXT_OPTIONS = [
  { value: "auto", tokens: null },
  { value: "2048", tokens: 2048 },
  { value: "4096", tokens: 4096 },
  { value: "8192", tokens: 8192 },
  { value: "16384", tokens: 16384 },
  { value: "32768", tokens: 32768 },
  { value: "65536", tokens: 65536 },
  { value: "131072", tokens: 131072 },
] as const;

function verdictBadgeClass(status: FitStatus): string {
  switch (status) {
    case "fits":
      return "badge badge-ok";
    case "fits_tight":
      return "badge badge-warn";
    case "does_not_fit":
      return "badge badge-err";
  }
}

interface PlannerCardProps {
  modelPath: string;
  ctxOption: string;
  kvType: KvCacheType;
  planner: PlannerState;
  onModelPathChange: (nextPath: string) => void;
  onCtxOptionChange: (nextCtx: string) => void;
  onKvTypeChange: (nextKv: KvCacheType) => void;
  onBrowseModel: () => void;
  onSubmit: (e: React.FormEvent) => void;
}

export function PlannerCard({
  modelPath,
  ctxOption,
  kvType,
  planner,
  onModelPathChange,
  onCtxOptionChange,
  onKvTypeChange,
  onBrowseModel,
  onSubmit,
}: PlannerCardProps) {
  const { t } = useTranslation();
  const unknownText = t("common.unknown");

  return (
    <section className="card" aria-labelledby="planner-heading">
      <div className="card-header-row">
        <div className="card-title-row">
          <span className="section-icon-box" aria-hidden="true">
            <HardDrive size={16} />
          </span>
          <div className="card-title-text">
            <h2 id="planner-heading" className="card-title">
              {t("planner.heading")}
            </h2>
            <p className="card-muted">{t("planner.description")}</p>
          </div>
        </div>
      </div>

      <div className="card-body">
        <form className="planner-form" onSubmit={onSubmit}>
          <div className="form-row">
            <label className="field-label" htmlFor="model-path-input">
              {t("planner.pathLabel")}
            </label>
            <div className="path-input-group">
              <input
                id="model-path-input"
                type="text"
                className="text-input"
                value={modelPath}
                onChange={(e) => onModelPathChange(e.target.value)}
                placeholder={t("planner.pathPlaceholder")}
              />
              <button
                type="button"
                className="btn btn-secondary"
                onClick={onBrowseModel}
              >
                {t("planner.chooseFile")}
              </button>
            </div>
          </div>

          <div className="controls-row">
            <div className="control-field">
              <label className="field-label" htmlFor="ctx-select">
                {t("planner.contextLabel")}
              </label>
              <select
                id="ctx-select"
                className="select-input"
                value={ctxOption}
                onChange={(e) => onCtxOptionChange(e.target.value)}
              >
                {CONTEXT_OPTIONS.map((opt) => (
                  <option key={opt.value} value={opt.value}>
                    {opt.tokens === null
                      ? t("planner.contextAuto")
                      : formatTokens(opt.tokens)}
                  </option>
                ))}
              </select>
            </div>

            <div className="control-field">
              <label className="field-label" htmlFor="kv-select">
                {t("planner.kvTypeLabel")}
              </label>
              <select
                id="kv-select"
                className="select-input"
                value={kvType}
                onChange={(e) => onKvTypeChange(e.target.value as KvCacheType)}
              >
                <option value="f16">{t("planner.kvTypes.f16")}</option>
                <option value="q8_0">{t("planner.kvTypes.q8_0")}</option>
                <option value="q4_0">{t("planner.kvTypes.q4_0")}</option>
              </select>
            </div>

            <div className="control-action">
              <button
                type="submit"
                className="btn btn-primary"
                disabled={
                  planner.kind === "loading" || modelPath.trim().length === 0
                }
              >
                {planner.kind === "loading"
                  ? t("planner.analyzing")
                  : t("planner.analyze")}
              </button>
            </div>
          </div>
        </form>

        {planner.kind === "error" && (
          <p className="error-banner" role="alert">
            {t("planner.error")} {formatUserError(planner.message, t)}
          </p>
        )}

        {planner.kind === "ready" && (
          <div className="stack-md plan-results">
            <div className="verdict-banner">
              <div>
                <span className={verdictBadgeClass(planner.data.plan.status)}>
                  {planner.data.plan.status === "fits" && (
                    <CheckCircle2 size={12} aria-hidden="true" />
                  )}
                  {planner.data.plan.status === "fits_tight" && (
                    <AlertTriangle size={12} aria-hidden="true" />
                  )}
                  {planner.data.plan.status === "does_not_fit" && (
                    <XCircle size={12} aria-hidden="true" />
                  )}
                  {t(`planner.verdict.${planner.data.plan.status}`)}
                </span>
                <div className="verdict-model-name">
                  {planner.data.model.metadata.name ?? planner.data.model.path}
                </div>
              </div>
              <div className="verdict-metrics">
                <div>
                  <span className="metric-label">
                    {t("planner.targetContext")}
                  </span>
                  <strong>{formatTokens(planner.data.plan.target_ctx)}</strong>
                </div>
                <div>
                  <span className="metric-label">
                    {t("planner.maxContext")}
                  </span>
                  <strong>
                    {formatTokens(planner.data.plan.max_context_tokens)}
                  </strong>
                </div>
              </div>
            </div>

            <p className="note-muted">{t("planner.kvUpperBoundNote")}</p>

            <div className="subsection">
              <h3 className="subsection-title">{t("planner.modelSummary")}</h3>
              <dl className="status-grid">
                <div className="status-item">
                  <dt>{t("planner.modelArch")}</dt>
                  <dd>{planner.data.model.metadata.architecture}</dd>
                </div>
                <div className="status-item">
                  <dt>{t("planner.modelQuant")}</dt>
                  <dd>
                    {formatQuantization(
                      planner.data.model.metadata.quantization,
                      unknownText.toUpperCase(),
                    )}
                  </dd>
                </div>
                <div className="status-item">
                  <dt>{t("planner.modelSize")}</dt>
                  <dd>{formatBytes(planner.data.model.file_size_bytes)}</dd>
                </div>
                <div className="status-item">
                  <dt>{t("planner.modelLayers")}</dt>
                  <dd>{planner.data.model.metadata.n_layer}</dd>
                </div>
                <div className="status-item">
                  <dt>{t("planner.modelHeads")}</dt>
                  <dd>
                    {planner.data.model.metadata.n_head} /{" "}
                    {planner.data.model.metadata.n_head_kv}
                  </dd>
                </div>
                <div className="status-item">
                  <dt>{t("planner.modelMaxCtx")}</dt>
                  <dd>
                    {formatTokens(planner.data.model.metadata.context_length)}
                  </dd>
                </div>
                <div className="status-item">
                  <dt>{t("planner.modelMoe")}</dt>
                  <dd>
                    {planner.data.model.metadata.expert_count &&
                    planner.data.model.metadata.expert_count > 1
                      ? t("planner.modelMoeValue", {
                          experts: planner.data.model.metadata.expert_count,
                          active:
                            planner.data.model.metadata.expert_used_count ?? 0,
                        })
                      : t("common.no")}
                  </dd>
                </div>
              </dl>
            </div>

            <div className="breakdown-grid">
              <div className="breakdown-card">
                <div className="breakdown-header">
                  <h3 className="subsection-title">
                    {t("planner.ramBreakdown")}
                  </h3>
                  <span className="muted-inline">
                    {formatPercent(
                      planner.data.plan.ram.required_bytes,
                      planner.data.plan.ram.budget_bytes,
                    )}
                  </span>
                </div>
                <p className="note-muted">
                  {t("planner.requiredVsBudget", {
                    required: formatBytes(planner.data.plan.ram.required_bytes),
                    budget: formatBytes(planner.data.plan.ram.budget_bytes),
                  })}
                </p>
                <dl className="mini-kv-list">
                  <div>
                    <dt>{t("planner.weights")}</dt>
                    <dd>
                      {formatBytes(planner.data.plan.ram.model_weights_bytes)}
                    </dd>
                  </div>
                  <div>
                    <dt>{t("planner.kvCache")}</dt>
                    <dd>{formatBytes(planner.data.plan.ram.kv_cache_bytes)}</dd>
                  </div>
                  <div>
                    <dt>{t("planner.computeBuffers")}</dt>
                    <dd>
                      {formatBytes(planner.data.plan.ram.compute_buffers_bytes)}
                    </dd>
                  </div>
                  <div>
                    <dt>{t("planner.osReserve")}</dt>
                    <dd>
                      {formatBytes(planner.data.plan.ram.os_reserve_bytes)}
                    </dd>
                  </div>
                </dl>
              </div>

              {planner.data.plan.vram && (
                <div className="breakdown-card">
                  <div className="breakdown-header">
                    <h3 className="subsection-title">
                      {t("planner.vramBreakdown")} (
                      {planner.data.plan.vram.gpu_name})
                    </h3>
                    <span className="muted-inline">
                      {formatPercent(
                        planner.data.plan.vram.required_bytes,
                        planner.data.plan.vram.budget_bytes,
                      )}
                    </span>
                  </div>
                  <p className="note-muted">
                    {t("planner.requiredVsBudget", {
                      required: formatBytes(
                        planner.data.plan.vram.required_bytes,
                      ),
                      budget: formatBytes(planner.data.plan.vram.budget_bytes),
                    })}
                  </p>
                  <dl className="mini-kv-list">
                    <div>
                      <dt>{t("planner.layersOffloaded")}</dt>
                      <dd>
                        {planner.data.plan.vram.layers_offloaded} /{" "}
                        {planner.data.plan.vram.total_layers}
                      </dd>
                    </div>
                    <div>
                      <dt>{t("planner.weights")}</dt>
                      <dd>
                        {formatBytes(
                          planner.data.plan.vram.model_weights_bytes,
                        )}
                      </dd>
                    </div>
                    <div>
                      <dt>{t("planner.kvCache")}</dt>
                      <dd>
                        {formatBytes(planner.data.plan.vram.kv_cache_bytes)}
                      </dd>
                    </div>
                    <div>
                      <dt>{t("planner.computeBuffers")}</dt>
                      <dd>
                        {formatBytes(
                          planner.data.plan.vram.compute_buffers_bytes,
                        )}
                      </dd>
                    </div>
                  </dl>
                </div>
              )}
            </div>

            {planner.data.plan.warnings.length > 0 && (
              <div className="subsection">
                <h3 className="subsection-title">
                  {t("planner.warningsHeading")}
                </h3>
                <ul className="warning-list">
                  {planner.data.plan.warnings.map((w, idx) => (
                    <li key={`${w.code}-${idx}`}>{formatPlanWarning(w, t)}</li>
                  ))}
                </ul>
              </div>
            )}

            {planner.data.plan.alternatives.length > 0 && (
              <div className="subsection">
                <h3 className="subsection-title">
                  {t("planner.alternativesHeading")}
                </h3>
                <ul className="alt-list">
                  {planner.data.plan.alternatives.map((alt, idx) => (
                    <li key={`${alt.kind}-${idx}`} className="alt-item">
                      <div className="alt-main">
                        <span
                          className={
                            alt.fits ? "badge badge-ok" : "badge badge-err"
                          }
                        >
                          {alt.fits ? t("planner.altFits") : t("planner.altNoFit")}
                        </span>
                        <strong>{t(`planner.altKind.${alt.kind}`)}</strong>
                        <span className="muted-inline">
                          {formatPlanAlternativeLabel(alt, t)}
                        </span>
                      </div>
                      <div className="alt-meta">
                        <span>
                          {t("planner.altRamVram", {
                            ram: formatBytes(alt.estimated_ram_required_bytes),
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
