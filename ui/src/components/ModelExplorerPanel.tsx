import {
  AlertTriangle,
  CheckCircle2,
  FolderPlus,
  FolderSearch,
  Play,
  RefreshCw,
  Sparkles,
  XCircle,
} from "lucide-react";
import { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";

import type {
  FitStatus,
  FolderScanError,
  ModelEntry,
  ModelPerformance,
  ModelScanResult,
  ModelSizeRecommendation,
} from "../types/speedia";
import { formatBytes, formatTokens, sanitizeDisplayText } from "../utils/format";
import { formatUserError } from "../utils/localize";
import {
  collectQuantizationOptions,
  filterModels,
  sortModels,
  type ModelFitFilter,
  type ModelPerformanceFilter,
  type ModelSortKey,
  type SortDirection,
} from "../utils/models";
import { ModelSizeGuidance } from "./ModelSizeGuidance";
import { OrbiMascot } from "./ui/OrbiMascot";

interface ModelExplorerPanelProps {
  embedded?: boolean;
  scanResult: ModelScanResult | null;
  scanning: boolean;
  errorMsg: string | null;
  selectedModelPath: string;
  busyAction: boolean;
  tunerRunning: boolean;
  sizeRecommendation?: ModelSizeRecommendation | null;
  onAddFolder: () => Promise<void>;
  onRemoveFolder: (folder: string) => Promise<void>;
  onRescan: () => Promise<void>;
  onSelectModel: (path: string) => void;
  onOptimizeModel: (path: string) => Promise<void>;
  onLaunchModel: (path: string) => Promise<void>;
}

function fitBadgeClass(status: FitStatus): string {
  switch (status) {
    case "fits":
      return "badge badge-ok";
    case "fits_tight":
      return "badge badge-warn";
    case "does_not_fit":
      return "badge badge-err";
  }
}

function performanceBadgeClass(perf: ModelPerformance): string {
  switch (perf.source) {
    case "measured":
      return "badge badge-ok";
    case "measured_other_power_state":
    case "partial":
      return "badge badge-warn";
    case "estimated":
      return "badge badge-neutral";
    case "unavailable":
      return "badge badge-neutral";
  }
}

export function ModelExplorerPanel({
  embedded = false,
  scanResult,
  scanning,
  errorMsg,
  selectedModelPath,
  busyAction,
  tunerRunning,
  sizeRecommendation = null,
  onAddFolder,
  onRemoveFolder,
  onRescan,
  onSelectModel,
  onOptimizeModel,
  onLaunchModel,
}: ModelExplorerPanelProps) {
  const { t } = useTranslation();

  const [search, setSearch] = useState("");
  const [fitFilter, setFitFilter] = useState<ModelFitFilter>("all");
  const [quantFilter, setQuantFilter] = useState<string>("all");
  const [perfFilter, setPerfFilter] = useState<ModelPerformanceFilter>("all");
  const [sortKey, setSortKey] = useState<ModelSortKey>("name");
  const [sortDir, setSortDir] = useState<SortDirection>("asc");
  const [showWarnings, setShowWarnings] = useState(false);

  const folders = scanResult?.folders ?? [];
  const allModels = useMemo(() => scanResult?.models ?? [], [scanResult]);
  const folderErrors = scanResult?.folder_errors ?? [];
  const warnings = scanResult?.warnings ?? [];

  const quantOptions = useMemo(
    () => collectQuantizationOptions(allModels),
    [allModels],
  );

  const visibleModels = useMemo(() => {
    const filtered = filterModels(allModels, {
      search,
      fit: fitFilter,
      quantization: quantFilter,
      performance: perfFilter,
    });
    return sortModels(filtered, sortKey, sortDir);
  }, [allModels, search, fitFilter, quantFilter, perfFilter, sortKey, sortDir]);

  const formatFolderError = (err: FolderScanError): string =>
    t(`models.folderErrorCodes.${err.code}`, {
      folder: sanitizeDisplayText(err.folder),
      defaultValue: sanitizeDisplayText(err.message),
    });

  const renderPerformance = (model: ModelEntry) => {
    const perf = model.performance;
    switch (perf.source) {
      case "measured":
        return (
          <div className="model-perf-cell">
            <strong>
              {t("models.perfMeasuredValue", {
                tg: perf.tg_tokens_per_sec.toFixed(1),
              })}
            </strong>
            <span className={performanceBadgeClass(perf)}>
              {t("models.perfBadge.measured")}
            </span>
          </div>
        );
      case "measured_other_power_state": {
        const badgeKey =
          perf.power_state === "battery"
            ? "models.perfBadge.measuredBattery"
            : perf.power_state === "ac"
              ? "models.perfBadge.measuredAc"
              : "models.perfBadge.measuredOtherPower";
        return (
          <div className="model-perf-cell">
            <strong>
              {t("models.perfMeasuredValue", {
                tg: perf.tg_tokens_per_sec.toFixed(1),
              })}
            </strong>
            <span className={performanceBadgeClass(perf)}>
              {t(badgeKey, { power: sanitizeDisplayText(perf.power_state) })}
            </span>
          </div>
        );
      }
      case "partial":
        return (
          <div className="model-perf-cell">
            <strong>
              {t("models.perfMeasuredValue", {
                tg: perf.tg_tokens_per_sec.toFixed(1),
              })}
            </strong>
            <span className={performanceBadgeClass(perf)}>
              {t("models.perfBadge.partial", {
                done: perf.steps_done,
                total: perf.steps_total,
              })}
            </span>
          </div>
        );
      case "estimated":
        return (
          <div className="model-perf-cell">
            <strong>
              {t("models.perfEstimatedValue", {
                tg: perf.tg_tokens_per_sec.toFixed(1),
              })}
            </strong>
            <span className={performanceBadgeClass(perf)}>
              {t("models.perfBadge.estimated")}
            </span>
            <span className="note-muted">
              {t("models.perfEstimatedCalibrationNote")}
            </span>
          </div>
        );
      case "unavailable":
        return (
          <div className="model-perf-cell">
            <span className="muted-inline">
              {t("models.perfUnavailable")}
            </span>
            <span className="note-muted">
              {t(`models.estimateUnavailable.${perf.reason_code}`, {
                defaultValue: sanitizeDisplayText(perf.reason),
              })}
            </span>
          </div>
        );
    }
  };

  const WrapperTag = embedded ? "div" : "section";
  const HeadingTag = embedded ? "h3" : "h2";

  const bodyContent = (
    <>

      {errorMsg && (
        <p className="error-banner" role="alert">
          {formatUserError(errorMsg, t)}
        </p>
      )}

      {/* Configured folders */}
      <div className="stack-sm">
        <div className="subsection-title">{t("models.foldersHeading")}</div>
        {folders.length === 0 ? (
          <p className="note-muted">{t("models.noFolders")}</p>
        ) : (
          <ul className="folder-chip-list" aria-label={t("models.foldersHeading")}>
            {folders.map((folder) => (
              <li key={folder} className="folder-chip">
                <span className="mono-text">{sanitizeDisplayText(folder)}</span>
                <button
                  type="button"
                  className="btn-inline-remove"
                  aria-label={t("models.removeFolderAria", {
                    folder: sanitizeDisplayText(folder),
                  })}
                  disabled={scanning}
                  onClick={() => void onRemoveFolder(folder)}
                >
                  {t("models.removeFolder")}
                </button>
              </li>
            ))}
          </ul>
        )}
      </div>

      {folderErrors.length > 0 && (
        <div className="warning-banner" role="alert">
          <strong>{t("models.folderErrorsHeading")}</strong>
          <ul className="warning-list">
            {folderErrors.map((err, idx) => (
              <li key={`${err.folder}-${idx}`}>{formatFolderError(err)}</li>
            ))}
          </ul>
        </div>
      )}

      {scanResult && (scanResult.timed_out || scanResult.truncated_file_limit) && (
        <p className="warning-banner" role="status">
          {scanResult.timed_out
            ? t("models.scanTimedOut")
            : t("models.scanTruncated")}
        </p>
      )}

      {/* Filters and sort controls */}
      {allModels.length > 0 && (
        <div className="models-toolbar">
          <div className="control-field control-grow">
            <label className="field-label" htmlFor="models-search-input">
              {t("models.filterSearchLabel")}
            </label>
            <input
              id="models-search-input"
              type="search"
              className="text-input"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              placeholder={t("models.filterSearchPlaceholder")}
            />
          </div>

          <div className="control-field">
            <label className="field-label" htmlFor="models-fit-filter">
              {t("models.filterFitLabel")}
            </label>
            <select
              id="models-fit-filter"
              className="select-input"
              value={fitFilter}
              onChange={(e) => setFitFilter(e.target.value as ModelFitFilter)}
            >
              <option value="all">{t("models.filterAll")}</option>
              <option value="fits">{t("planner.verdict.fits")}</option>
              <option value="fits_tight">
                {t("planner.verdict.fits_tight")}
              </option>
              <option value="does_not_fit">
                {t("planner.verdict.does_not_fit")}
              </option>
            </select>
          </div>

          <div className="control-field">
            <label className="field-label" htmlFor="models-quant-filter">
              {t("models.filterQuantLabel")}
            </label>
            <select
              id="models-quant-filter"
              className="select-input"
              value={quantFilter}
              onChange={(e) => setQuantFilter(e.target.value)}
            >
              <option value="all">{t("models.filterAll")}</option>
              {quantOptions.map((q) => (
                <option key={q} value={q}>
                  {q}
                </option>
              ))}
            </select>
          </div>

          <div className="control-field">
            <label className="field-label" htmlFor="models-perf-filter">
              {t("models.filterPerfLabel")}
            </label>
            <select
              id="models-perf-filter"
              className="select-input"
              value={perfFilter}
              onChange={(e) =>
                setPerfFilter(e.target.value as ModelPerformanceFilter)
              }
            >
              <option value="all">{t("models.filterAll")}</option>
              <option value="measured">{t("models.perfBadge.measured")}</option>
              <option value="partial">{t("models.perfFilterPartial")}</option>
              <option value="estimated">
                {t("models.perfBadge.estimated")}
              </option>
              <option value="unavailable">{t("models.perfUnavailable")}</option>
            </select>
          </div>

          <div className="control-field">
            <label className="field-label" htmlFor="models-sort-select">
              {t("models.sortLabel")}
            </label>
            <div className="sort-control-group">
              <select
                id="models-sort-select"
                className="select-input"
                value={sortKey}
                onChange={(e) => setSortKey(e.target.value as ModelSortKey)}
              >
                <option value="name">{t("models.sortBy.name")}</option>
                <option value="size">{t("models.sortBy.size")}</option>
                <option value="speed">{t("models.sortBy.speed")}</option>
                <option value="context">{t("models.sortBy.context")}</option>
                <option value="fit">{t("models.sortBy.fit")}</option>
              </select>
              <button
                type="button"
                className="btn btn-secondary"
                aria-label={
                  sortDir === "asc"
                    ? t("models.sortDescAria")
                    : t("models.sortAscAria")
                }
                onClick={() =>
                  setSortDir((prev) => (prev === "asc" ? "desc" : "asc"))
                }
              >
                {sortDir === "asc" ? t("models.sortAsc") : t("models.sortDesc")}
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Results list */}
      {folders.length > 0 && allModels.length === 0 && !scanning && (
        <p className="note-muted">{t("models.noModelsFound")}</p>
      )}

      {!scanning && allModels.length === 0 && (
        <div className="empty-state empty-state-with-orbi">
          <OrbiMascot variant="thinking" size={64} />
          <ModelSizeGuidance recommendation={sizeRecommendation} />
        </div>
      )}

      {allModels.length > 0 && visibleModels.length === 0 && (
        <div className="empty-state">
          <OrbiMascot variant="thinking" size={56} />
          <p className="note-muted">{t("models.noFilterMatches")}</p>
        </div>
      )}

      {visibleModels.length > 0 && (
        <div
          className="model-table-wrap"
          role="region"
          aria-label={t("models.listRegionLabel")}
          tabIndex={0}
        >
          <ul className="model-list">
            {visibleModels.map((model) => {
              const isSelected =
                selectedModelPath.trim().toLowerCase() ===
                model.path.trim().toLowerCase();
              return (
                <li
                  key={model.path}
                  className={
                    isSelected ? "model-row model-row-selected" : "model-row"
                  }
                >
                  <div className="model-row-main">
                    <div className="model-row-header">
                      <strong className="model-row-title">
                        {sanitizeDisplayText(model.name)}
                      </strong>
                      <div className="badge-row">
                        <span className={fitBadgeClass(model.fit_status)}>
                          {model.fit_status === "fits" && (
                            <CheckCircle2 size={12} aria-hidden="true" />
                          )}
                          {model.fit_status === "fits_tight" && (
                            <AlertTriangle size={12} aria-hidden="true" />
                          )}
                          {model.fit_status === "does_not_fit" && (
                            <XCircle size={12} aria-hidden="true" />
                          )}
                          {t(`planner.verdict.${model.fit_status}`)}
                        </span>
                        <span className="badge badge-neutral mono-text">
                          {sanitizeDisplayText(model.quantization_label)}
                        </span>
                        {model.parameter_label && (
                          <span className="badge badge-neutral mono-text">
                            {sanitizeDisplayText(model.parameter_label)}
                          </span>
                        )}
                        {model.architecture_kind.kind === "moe" ? (
                          <span className="badge badge-info">
                            {model.architecture_kind.expert_used_count !== null
                              ? t("models.archMoe", {
                                  active:
                                    model.architecture_kind.expert_used_count,
                                  total: model.architecture_kind.expert_count,
                                })
                              : t("models.archMoeUnknownActive", {
                                  total: model.architecture_kind.expert_count,
                                })}
                          </span>
                        ) : (
                          <span className="badge badge-neutral">
                            {t("models.archDense")}
                          </span>
                        )}
                        {model.multipart.status === "complete" && (
                          <span className="badge badge-neutral">
                            {t("models.multipartComplete", {
                              shards: model.multipart.shards,
                            })}
                          </span>
                        )}
                        {model.multipart.status === "incomplete" && (
                          <span className="badge badge-warn">
                            <AlertTriangle size={12} aria-hidden="true" />
                            {t("models.multipartIncomplete", {
                              found: model.multipart.found,
                              expected: model.multipart.expected,
                            })}
                          </span>
                        )}
                      </div>
                    </div>

                    <div className="model-row-meta">
                      <span>{formatBytes(model.total_size_bytes)}</span>
                      <span>{sanitizeDisplayText(model.architecture)}</span>
                      <span>
                        {t("models.contextLabel", {
                          ctx: formatTokens(model.max_context_tokens),
                        })}
                      </span>
                      <span className="mono-text">
                        {sanitizeDisplayText(model.file_name)}
                      </span>
                    </div>
                  </div>

                  <div className="model-row-right">
                    {renderPerformance(model)}
                    <div className="model-row-actions">
                      <button
                        type="button"
                        className="btn btn-secondary btn-sm"
                        onClick={() => onSelectModel(model.path)}
                      >
                        {isSelected
                          ? t("models.selectedAction")
                          : t("models.selectAction")}
                      </button>
                      <button
                        type="button"
                        className="btn btn-secondary btn-sm"
                        disabled={tunerRunning || busyAction}
                        onClick={() => void onOptimizeModel(model.path)}
                      >
                        <Sparkles size={13} aria-hidden="true" />
                        {t("models.optimizeAction")}
                      </button>
                      <button
                        type="button"
                        className="btn btn-primary btn-sm"
                        disabled={busyAction || tunerRunning}
                        onClick={() => void onLaunchModel(model.path)}
                      >
                        <Play size={13} aria-hidden="true" />
                        {t("models.launchAction")}
                      </button>
                    </div>
                  </div>
                </li>
              );
            })}
          </ul>
        </div>
      )}

      {warnings.length > 0 && (
        <div className="subsection">
          <button
            type="button"
            className="btn btn-secondary btn-sm"
            aria-expanded={showWarnings}
            onClick={() => setShowWarnings((prev) => !prev)}
          >
            {showWarnings
              ? t("models.hideWarnings")
              : t("models.showWarnings", { count: warnings.length })}
          </button>
          {showWarnings && (
            <ul className="warning-list">
              {warnings.map((w, idx) => (
                <li key={`${w.path}-${idx}`}>
                  <span className="mono-text">
                    {sanitizeDisplayText(w.path)}
                  </span>
                  : {sanitizeDisplayText(w.message)}
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
    </>
  );

  return (
    <WrapperTag
      className={embedded ? "stack-sm embedded-explorer" : "card"}
      aria-labelledby={embedded ? undefined : "models-explorer-heading"}
    >
      <div className="card-header-row">
        <div className={embedded ? undefined : "card-title-row"}>
          {!embedded && (
            <span className="section-icon-box" aria-hidden="true">
              <FolderSearch size={16} />
            </span>
          )}
          <div className={embedded ? undefined : "card-title-text"}>
            <HeadingTag
              id="models-explorer-heading"
              className={embedded ? "subsection-title" : "card-title"}
            >
              {t("models.heading")}
            </HeadingTag>
            <p className={embedded ? "note-muted" : "card-muted"}>
              {t("models.description")}
            </p>
          </div>
        </div>
        <div className="engine-actions-bar">
          <button
            type="button"
            className="btn btn-primary btn-sm"
            disabled={scanning}
            onClick={() => void onAddFolder()}
          >
            <FolderPlus size={14} aria-hidden="true" />
            {t("models.addFolder")}
          </button>
          <button
            type="button"
            className="btn btn-secondary btn-sm"
            disabled={scanning || folders.length === 0}
            onClick={() => void onRescan()}
          >
            <RefreshCw size={14} aria-hidden="true" />
            {scanning ? t("models.scanning") : t("models.rescan")}
          </button>
        </div>
      </div>

      {embedded ? (
        bodyContent
      ) : (
        <div className="card-body stack-sm">{bodyContent}</div>
      )}
    </WrapperTag>
  );
}
