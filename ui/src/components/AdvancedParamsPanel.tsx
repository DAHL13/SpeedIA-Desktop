import {
  Check,
  Copy,
  Download,
  Play,
  RotateCcw,
  Save,
  SlidersHorizontal,
  Square,
  Trash2,
  Upload,
} from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";

import type { SupportedLanguage } from "../i18n";
import type {
  CommandPreviewResponse,
  EngineConfig,
  EngineKind,
  EngineRuntimeSnapshot,
  EngineStatus,
  OptimizationGoal,
  ParamCatalog,
  ParamCategory,
  ParamDefinition,
  ProfileCatalogResponse,
  SupportedFlags,
} from "../types/speedia";
import { sanitizeDisplayText } from "../utils/format";
import { formatOmittedFlagReason } from "../utils/localize";
import {
  diffConfigs,
  formatParamValue,
  getConfigParamValue,
  isParamSupported,
  isParamSupportedByOllama,
  setConfigParamValue,
} from "../utils/profiles";

interface AdvancedParamsPanelProps {
  lang: SupportedLanguage;
  catalog: ParamCatalog | null;
  profilesResponse: ProfileCatalogResponse | null;
  activeProfileId: string;
  draftConfig: EngineConfig;
  supportedFlags: SupportedFlags | null;
  preview: CommandPreviewResponse | null;
  snapshot: EngineRuntimeSnapshot | null;
  busyAction: boolean;
  hasAcceptedEngine: boolean;
  modelPath: string;
  engineKind?: EngineKind;
  onDraftChange: (next: EngineConfig) => void;
  onSelectProfile: (profileId: string) => Promise<void>;
  onResetToProfile: () => void;
  onSaveCustomProfile: (
    id: string | null,
    name: string,
    goal: OptimizationGoal,
    description: string | null,
    config: EngineConfig,
  ) => Promise<void>;
  onDeleteCustomProfile: (profileId: string) => Promise<void>;
  onExportProfile: (profileId: string) => Promise<void>;
  onImportProfile: () => Promise<void>;
  onLaunch: () => Promise<void>;
  onStop: () => Promise<void>;
  onRestart: () => Promise<void>;
}

const CATEGORY_ORDER: ParamCategory[] = [
  "compute",
  "memory",
  "attention_kv",
  "moe",
  "network",
];

function riskBadgeClass(risk: ParamDefinition["risk"]): string {
  switch (risk) {
    case "safe":
      return "badge badge-ok";
    case "advanced":
      return "badge badge-warn";
    case "may_reduce_quality":
      return "badge badge-err";
  }
}

export function AdvancedParamsPanel({
  lang,
  catalog,
  profilesResponse,
  activeProfileId,
  draftConfig,
  supportedFlags,
  preview,
  snapshot,
  busyAction,
  hasAcceptedEngine,
  modelPath,
  engineKind = "llama_cpp",
  onDraftChange,
  onSelectProfile,
  onResetToProfile,
  onSaveCustomProfile,
  onDeleteCustomProfile,
  onExportProfile,
  onImportProfile,
  onLaunch,
  onStop,
  onRestart,
}: AdvancedParamsPanelProps) {
  const { t } = useTranslation();
  const [showSaveForm, setShowSaveForm] = useState(false);
  const [saveName, setSaveName] = useState("");
  const [saveGoal, setSaveGoal] = useState<OptimizationGoal>("fast");
  const [saveDesc, setSaveDesc] = useState("");
  const [savingProfile, setSavingProfile] = useState(false);
  const [copiedCommand, setCopiedCommand] = useState(false);
  const [activeTooltipId, setActiveTooltipId] = useState<string | null>(null);
  const [dismissedTooltipId, setDismissedTooltipId] = useState<string | null>(
    null,
  );

  useEffect(() => {
    if (!activeTooltipId) return;
    const handleEscape = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") {
        setDismissedTooltipId(activeTooltipId);
      }
    };
    window.addEventListener("keydown", handleEscape);
    return () => window.removeEventListener("keydown", handleEscape);
  }, [activeTooltipId]);

  const selectedResolved = useMemo(
    () =>
      (profilesResponse?.profiles ?? []).find(
        (p) => p.profile.id === activeProfileId,
      ) ?? null,
    [profilesResponse, activeProfileId],
  );

  const diffs = useMemo(() => {
    if (!catalog || !selectedResolved) {
      return [];
    }
    return diffConfigs(draftConfig, selectedResolved.profile.config, catalog);
  }, [catalog, draftConfig, selectedResolved]);

  const groupedParams = useMemo(() => {
    if (!catalog) {
      return [];
    }
    const visible = catalog.parameters.filter((p) => p.visible_in_advanced);
    return CATEGORY_ORDER.map((category) => ({
      category,
      params: visible.filter((p) => p.category === category),
    })).filter((group) => group.params.length > 0);
  }, [catalog]);

  const currentStatus: EngineStatus = snapshot?.status ?? { state: "stopped" };
  const isActive =
    currentStatus.state === "running" ||
    currentStatus.state === "starting" ||
    currentStatus.state === "unhealthy";

  const commandLine = sanitizeDisplayText(preview?.command_line ?? "");

  const handleCopyCommand = async () => {
    if (!commandLine) return;
    try {
      await navigator.clipboard.writeText(commandLine);
      setCopiedCommand(true);
      setTimeout(() => setCopiedCommand(false), 1800);
    } catch {
      // Ignore clipboard failure.
    }
  };

  const handleOpenSaveForm = () => {
    if (selectedResolved && !selectedResolved.profile.builtin) {
      setSaveName(selectedResolved.profile.name);
      setSaveGoal(selectedResolved.profile.goal);
      setSaveDesc(selectedResolved.profile.description ?? "");
    } else {
      setSaveName("");
      setSaveGoal(selectedResolved?.profile.goal ?? "fast");
      setSaveDesc("");
    }
    setShowSaveForm(true);
  };

  const handleSaveSubmit = async (e: React.FormEvent, overwriteId: string | null) => {
    e.preventDefault();
    if (!saveName.trim()) return;
    setSavingProfile(true);
    try {
      await onSaveCustomProfile(
        overwriteId,
        saveName.trim(),
        saveGoal,
        saveDesc.trim() ? saveDesc.trim() : null,
        draftConfig,
      );
      setShowSaveForm(false);
    } finally {
      setSavingProfile(false);
    }
  };

  const autoLabel = t("engine.autoPlaceholder");
  const yesLabel = t("common.yes");
  const noLabel = t("common.no");

  return (
    <section className="card" aria-labelledby="advanced-params-heading">
      <div className="card-header-row">
        <div className="card-title-row">
          <span className="section-icon-box" aria-hidden="true">
            <SlidersHorizontal size={16} />
          </span>
          <div className="card-title-text">
            <h2 id="advanced-params-heading" className="card-title">
              {t("catalog.heading")}
            </h2>
            <p className="card-muted">{t("catalog.description")}</p>
          </div>
        </div>
        <span className="badge badge-info mono-text">
          {catalog ? `${catalog.parameters.filter((p) => p.visible_in_advanced).length}` : "0"}
        </span>
      </div>

      <div className="card-body">

      {/* Profile Management Bar */}
      <div className="subsection">
        <div className="controls-row">
          <div className="control-field control-grow">
            <label className="field-label" htmlFor="advanced-profile-select">
              {t("profiles.activeLabel")}
            </label>
            <select
              id="advanced-profile-select"
              className="select-input"
              value={activeProfileId}
              onChange={(e) => void onSelectProfile(e.target.value)}
            >
              {(profilesResponse?.profiles ?? []).map((entry) => (
                <option key={entry.profile.id} value={entry.profile.id}>
                  {entry.profile.builtin
                    ? `${t(`profiles.builtinNames.${entry.profile.goal}`, {
                        defaultValue: entry.profile.name,
                      })} (${t("profiles.builtinTag")})`
                    : `${sanitizeDisplayText(entry.profile.name)} (${t("profiles.customTag")})`}
                </option>
              ))}
            </select>
          </div>

          <button
            type="button"
            className="btn btn-secondary btn-sm"
            onClick={onResetToProfile}
            disabled={!selectedResolved}
          >
            <RotateCcw size={13} aria-hidden="true" />
            {t("profiles.resetToSuggested")}
          </button>
          <button
            type="button"
            className="btn btn-primary btn-sm"
            onClick={handleOpenSaveForm}
          >
            <Save size={13} aria-hidden="true" />
            {t("profiles.saveAsCustom")}
          </button>
          {selectedResolved && !selectedResolved.profile.builtin && (
            <button
              type="button"
              className="btn btn-secondary btn-sm"
              onClick={() =>
                void onDeleteCustomProfile(selectedResolved.profile.id)
              }
            >
              <Trash2 size={13} aria-hidden="true" />
              {t("profiles.deleteCustom")}
            </button>
          )}
          <button
            type="button"
            className="btn btn-secondary btn-sm"
            onClick={() => void onExportProfile(activeProfileId)}
          >
            <Download size={13} aria-hidden="true" />
            {t("profiles.exportJson")}
          </button>
          <button
            type="button"
            className="btn btn-secondary btn-sm"
            onClick={() => void onImportProfile()}
          >
            <Upload size={13} aria-hidden="true" />
            {t("profiles.importJson")}
          </button>
        </div>

        {showSaveForm && (
          <form
            className="save-profile-form"
            onSubmit={(e) =>
              void handleSaveSubmit(
                e,
                selectedResolved && !selectedResolved.profile.builtin
                  ? selectedResolved.profile.id
                  : null,
              )
            }
          >
            <div className="controls-row">
              <div className="control-field control-grow">
                <label className="field-label" htmlFor="save-profile-name">
                  {t("profiles.nameLabel")}
                </label>
                <input
                  id="save-profile-name"
                  type="text"
                  className="text-input"
                  value={saveName}
                  onChange={(e) => setSaveName(e.target.value)}
                  placeholder={t("profiles.namePlaceholder")}
                  required
                />
              </div>
              <div className="control-field">
                <label className="field-label" htmlFor="save-profile-goal">
                  {t("profiles.goalLabel")}
                </label>
                <select
                  id="save-profile-goal"
                  className="select-input"
                  value={saveGoal}
                  onChange={(e) =>
                    setSaveGoal(e.target.value as OptimizationGoal)
                  }
                >
                  <option value="fast">{t("profiles.builtinNames.fast")}</option>
                  <option value="long_context">
                    {t("profiles.builtinNames.long_context")}
                  </option>
                  <option value="lightweight">
                    {t("profiles.builtinNames.lightweight")}
                  </option>
                </select>
              </div>
            </div>
            <div className="form-row">
              <label className="field-label" htmlFor="save-profile-desc">
                {t("profiles.descriptionLabel")}
              </label>
              <input
                id="save-profile-desc"
                type="text"
                className="text-input"
                value={saveDesc}
                onChange={(e) => setSaveDesc(e.target.value)}
              />
            </div>
            <div className="engine-actions-bar">
              <button
                type="submit"
                className="btn btn-primary"
                disabled={savingProfile || saveName.trim().length === 0}
              >
                {selectedResolved && !selectedResolved.profile.builtin
                  ? t("profiles.overwriteCustom")
                  : t("profiles.saveNewCustom")}
              </button>
              {selectedResolved && !selectedResolved.profile.builtin && (
                <button
                  type="button"
                  className="btn btn-secondary"
                  disabled={savingProfile || saveName.trim().length === 0}
                  onClick={(e) => void handleSaveSubmit(e, null)}
                >
                  {t("profiles.saveAsNewCopy")}
                </button>
              )}
              <button
                type="button"
                className="btn btn-secondary"
                onClick={() => setShowSaveForm(false)}
              >
                {t("profiles.cancelSave")}
              </button>
            </div>
          </form>
        )}
      </div>

      {/* Comparison Table: Suggested vs Current */}
      {diffs.length > 0 && (
        <div className="subsection">
          <h3 className="subsection-title">{t("profiles.comparisonHeading")}</h3>
          <div
            className="diff-table-wrap"
            tabIndex={0}
            role="region"
            aria-label={t("profiles.comparisonHeading")}
          >
            <table className="diff-table">
              <thead>
                <tr>
                  <th>{t("profiles.diffParam")}</th>
                  <th>{t("profiles.diffSuggested")}</th>
                  <th>{t("profiles.diffCurrent")}</th>
                </tr>
              </thead>
              <tbody>
                {diffs.map((entry) => (
                  <tr key={entry.param.id}>
                    <td>
                      <strong>{entry.param.label[lang]}</strong>{" "}
                      <span className="mono-text muted-inline">
                        ({entry.param.flag})
                      </span>
                    </td>
                    <td className="mono-text">
                      {formatParamValue(
                        entry.suggested,
                        autoLabel,
                        yesLabel,
                        noLabel,
                      )}
                    </td>
                    <td className="mono-text diff-current-val">
                      {formatParamValue(
                        entry.current,
                        autoLabel,
                        yesLabel,
                        noLabel,
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </div>
      )}

      {/* Catalog-Driven Parameter Groups */}
      {groupedParams.map((group) => (
        <div key={group.category} className="subsection">
          <h3 className="subsection-title">
            {t(`catalog.categories.${group.category}`)}
          </h3>
          <div className="catalog-param-grid">
            {group.params.map((param) => {
              const value = getConfigParamValue(draftConfig, param.id);
              const isOllamaMode = engineKind === "ollama";
              const supported = isOllamaMode
                ? isParamSupportedByOllama(param.id)
                : isParamSupported(param, supportedFlags);
              const inputId = `catalog-param-${param.id}`;
              const nameId = `${inputId}-name`;
              const enabledId = `${inputId}-enabled`;
              const descId = `${inputId}-desc`;
              const unsupportedId = `${inputId}-unsupported`;
              const describedBy = supported
                ? descId
                : `${descId} ${unsupportedId}`;

              return (
                <div
                  key={param.id}
                  className={
                    supported
                      ? "catalog-param-card"
                      : "catalog-param-card catalog-param-unsupported"
                  }
                >
                  <div className="catalog-param-header">
                    <div className="catalog-param-title-group">
                      {param.param_type === "boolean" ? (
                        <span id={nameId} className="catalog-param-label">
                          <span>{param.label[lang]}</span>
                          <code className="flag-pill">{param.flag}</code>
                        </span>
                      ) : (
                        <label className="catalog-param-label" htmlFor={inputId}>
                          <span>{param.label[lang]}</span>
                          <code className="flag-pill">{param.flag}</code>
                        </label>
                      )}
                      <span
                        className={
                          dismissedTooltipId === param.id
                            ? "param-tooltip-wrap param-tooltip-dismissed"
                            : "param-tooltip-wrap"
                        }
                        onMouseEnter={() => {
                          setActiveTooltipId(param.id);
                          setDismissedTooltipId((prev) =>
                            prev === param.id ? null : prev,
                          );
                        }}
                        onMouseLeave={() => {
                          setActiveTooltipId((prev) =>
                            prev === param.id ? null : prev,
                          );
                          setDismissedTooltipId((prev) =>
                            prev === param.id ? null : prev,
                          );
                        }}
                        onFocus={() => {
                          setActiveTooltipId(param.id);
                          setDismissedTooltipId((prev) =>
                            prev === param.id ? null : prev,
                          );
                        }}
                        onBlur={(e) => {
                          if (!e.currentTarget.contains(e.relatedTarget as Node | null)) {
                            setActiveTooltipId((prev) =>
                              prev === param.id ? null : prev,
                            );
                            setDismissedTooltipId((prev) =>
                              prev === param.id ? null : prev,
                            );
                          }
                        }}
                      >
                        <button
                          type="button"
                          className="param-tooltip-btn"
                          aria-label={t("catalog.tooltipLabel", {
                            name: param.label[lang],
                          })}
                          aria-describedby={`param-tooltip-${param.id}`}
                        >
                          {t("catalog.tooltipIcon")}
                        </button>
                        <span
                          id={`param-tooltip-${param.id}`}
                          className="param-tooltip-popover"
                          role="tooltip"
                        >
                          {param.description[lang]}
                        </span>
                      </span>
                    </div>
                    <span className={riskBadgeClass(param.risk)}>
                      {t(`catalog.risk.${param.risk}`)}
                    </span>
                  </div>

                  {param.param_type === "boolean" && (
                    <label className="checkbox-row" htmlFor={inputId}>
                      <input
                        id={inputId}
                        type="checkbox"
                        aria-labelledby={`${nameId} ${enabledId}`}
                        aria-describedby={describedBy}
                        checked={Boolean(value)}
                        onChange={(e) =>
                          onDraftChange(
                            setConfigParamValue(
                              draftConfig,
                              param.id,
                              e.target.checked,
                            ),
                          )
                        }
                      />
                      <span id={enabledId}>{t("catalog.enabledLabel")}</span>
                    </label>
                  )}

                  {param.param_type === "integer" && (
                    <input
                      id={inputId}
                      type="number"
                      className="text-input"
                      aria-describedby={describedBy}
                      min={param.range?.min}
                      max={param.range?.max}
                      step={param.range?.step ?? 1}
                      placeholder={param.nullable ? autoLabel : ""}
                      value={
                        typeof value === "number" ? String(value) : ""
                      }
                      onChange={(e) => {
                        const raw = e.target.value.trim();
                        if (!raw) {
                          if (param.nullable) {
                            onDraftChange(
                              setConfigParamValue(draftConfig, param.id, null),
                            );
                          }
                          return;
                        }
                        const parsed = Number.parseInt(raw, 10);
                        if (Number.isFinite(parsed)) {
                          onDraftChange(
                            setConfigParamValue(draftConfig, param.id, parsed),
                          );
                        }
                      }}
                    />
                  )}

                  {param.param_type === "enum" && (
                    <select
                      id={inputId}
                      className="select-input"
                      aria-describedby={describedBy}
                      value={typeof value === "string" ? value : ""}
                      onChange={(e) =>
                        onDraftChange(
                          setConfigParamValue(
                            draftConfig,
                            param.id,
                            e.target.value ? e.target.value : null,
                          ),
                        )
                      }
                    >
                      {param.nullable && (
                        <option value="">{autoLabel}</option>
                      )}
                      {param.options.map((opt) => (
                        <option key={opt.value} value={opt.value}>
                          {opt.label[lang]}
                        </option>
                      ))}
                    </select>
                  )}

                  {param.param_type === "string_list" && (
                    <input
                      id={inputId}
                      type="text"
                      className="text-input mono-text"
                      aria-describedby={describedBy}
                      placeholder={t("catalog.overrideTensorsPlaceholder")}
                      value={
                        Array.isArray(value) ? value.join(", ") : ""
                      }
                      onChange={(e) => {
                        const list = e.target.value
                          .split(/[,\n]/)
                          .map((s) => s.trim())
                          .filter((s) => s.length > 0);
                        onDraftChange(
                          setConfigParamValue(draftConfig, param.id, list),
                        );
                      }}
                    />
                  )}

                  <p id={descId} className="note-muted">
                    {param.description[lang]}
                  </p>

                  {!supported && (
                    <p id={unsupportedId} className="param-unsupported-note">
                      {isOllamaMode
                        ? t("catalog.unsupportedByOllamaNote")
                        : t("catalog.unsupportedFlagNote", { flag: param.flag })}
                    </p>
                  )}
                </div>
              );
            })}
          </div>
        </div>
      ))}

      {/* Generated Command & Launch Controls */}
      <div className="subsection">
        <div className="card-header-row">
          <h3 className="subsection-title">{t("engine.commandHeading")}</h3>
          <button
            type="button"
            className="btn btn-secondary btn-sm"
            disabled={!commandLine}
            onClick={() => void handleCopyCommand()}
          >
            {copiedCommand ? (
              <Check size={13} aria-hidden="true" />
            ) : (
              <Copy size={13} aria-hidden="true" />
            )}
            {copiedCommand ? t("engine.copied") : t("engine.copyCommand")}
          </button>
        </div>
        <div className="sr-only" role="status" aria-live="polite" aria-atomic="true">
          {copiedCommand ? t("a11y.copiedAnnouncement") : ""}
        </div>
        <pre
          className="command-box"
          tabIndex={0}
          role="region"
          aria-label={t("engine.commandHeading")}
        >
          {commandLine || t("engine.commandEmpty")}
        </pre>

        {preview && preview.omitted_flags.length > 0 && (
          <ul className="warning-list">
            {preview.omitted_flags.map((w, idx) => (
              <li key={`${w.flag}-${idx}`}>
                {t("engine.omittedFlag", {
                  flag: w.flag,
                  param: w.param,
                  reason: formatOmittedFlagReason(w, t),
                })}
              </li>
            ))}
          </ul>
        )}

        <div className="engine-actions-bar">
          <button
            type="button"
            className="btn btn-primary"
            disabled={
              busyAction ||
              isActive ||
              !hasAcceptedEngine ||
              (engineKind !== "ollama" && modelPath.trim().length === 0)
            }
            onClick={() => void onLaunch()}
          >
            <Play size={14} aria-hidden="true" />
            {t("engine.start")}
          </button>
          <button
            type="button"
            className="btn btn-secondary"
            disabled={busyAction || !isActive}
            onClick={() => void onStop()}
          >
            <Square size={14} aria-hidden="true" />
            {t("engine.stop")}
          </button>
          <button
            type="button"
            className="btn btn-secondary"
            disabled={
              busyAction ||
              !snapshot?.binary_path ||
              (snapshot.engine_kind ?? "llama_cpp") !== engineKind
            }
            onClick={() => void onRestart()}
          >
            <RotateCcw size={14} aria-hidden="true" />
            {t("engine.restart")}
          </button>
        </div>
      </div>
      </div>
    </section>
  );
}
