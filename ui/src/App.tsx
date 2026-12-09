import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import { useTranslation } from "react-i18next";

import "./App.css";
import { EnginePanel } from "./components/EnginePanel";
import { SystemSafetyPanel } from "./components/SystemSafetyPanel";
import { SUPPORTED_LANGUAGES, type SupportedLanguage } from "./i18n";
import type {
  AppInfo,
  Detected,
  FitStatus,
  HardwareFingerprint,
  KvCacheType,
  PlanModelResponse,
  SystemSafetySnapshot,
} from "./types/speedia";
import {
  formatBytes,
  formatPercent,
  formatQuantization,
  formatTokens,
} from "./utils/format";

type BackendState =
  | { kind: "loading" }
  | { kind: "ready"; info: AppInfo }
  | { kind: "preview" };

type HardwareState =
  | { kind: "loading" }
  | { kind: "ready"; data: HardwareFingerprint }
  | { kind: "error"; message: string };

type PlannerState =
  | { kind: "idle" }
  | { kind: "loading" }
  | { kind: "ready"; data: PlanModelResponse }
  | { kind: "error"; message: string };

function renderDetected<T>(
  val: Detected<T>,
  formatKnown: (v: T) => string,
  unknownLabel: string,
): string {
  return val.status === "known" ? formatKnown(val.value) : unknownLabel;
}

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

const CONTEXT_OPTIONS = [
  { value: "auto", tokens: null },
  { value: "2048", tokens: 2048 },
  { value: "4096", tokens: 4096 },
  { value: "8192", tokens: 8192 },
  { value: "16384", tokens: 16384 },
  { value: "32768", tokens: 32768 },
  { value: "65536", tokens: 65536 },
  { value: "131072", tokens: 131072 },
] as const;

function App() {
  const { t, i18n } = useTranslation();
  const [backend, setBackend] = useState<BackendState>({ kind: "loading" });
  const [hardware, setHardware] = useState<HardwareState>({ kind: "loading" });
  const [modelPath, setModelPath] = useState("");
  const [ctxOption, setCtxOption] = useState<string>("auto");
  const [kvType, setKvType] = useState<KvCacheType>("f16");
  const [planner, setPlanner] = useState<PlannerState>({ kind: "idle" });
  const [safety, setSafety] = useState<SystemSafetySnapshot | null>(null);
  const [trayStartNote, setTrayStartNote] = useState(false);

  const currentLang: SupportedLanguage = i18n.resolvedLanguage === "es" ? "es" : "en";

  const loadSafety = useCallback(async () => {
    try {
      const snap = await invoke<SystemSafetySnapshot>("get_system_safety_status");
      setSafety(snap);
    } catch {
      // Ignore in browser preview mode.
    }
  }, []);

  const loadHardware = useCallback(async () => {
    setHardware({ kind: "loading" });
    try {
      const data = await invoke<HardwareFingerprint>("detect_hardware");
      setHardware({ kind: "ready", data });
    } catch (err) {
      setHardware({
        kind: "error",
        message: err instanceof Error ? err.message : String(err),
      });
    }
  }, []);

  useEffect(() => {
    let cancelled = false;

    invoke<AppInfo>("get_app_info")
      .then((info) => {
        if (!cancelled) {
          setBackend({ kind: "ready", info });
          void loadHardware();
          void loadSafety();
          void invoke("set_ui_language", { lang: currentLang }).catch(() => {});
        }
      })
      .catch(() => {
        if (!cancelled) {
          setBackend({ kind: "preview" });
          setHardware({ kind: "error", message: "" });
        }
      });

    return () => {
      cancelled = true;
    };
  }, [loadHardware, loadSafety, currentLang]);

  useEffect(() => {
    let unlistenSafety: (() => void) | undefined;
    let unlistenTrayStart: (() => void) | undefined;

    void listen<SystemSafetySnapshot>("system://safety-updated", (event) => {
      setSafety(event.payload);
    }).then((fn) => {
      unlistenSafety = fn;
    });

    void listen("tray://start-requested", () => {
      setTrayStartNote(true);
    }).then((fn) => {
      unlistenTrayStart = fn;
    });

    return () => {
      if (unlistenSafety) unlistenSafety();
      if (unlistenTrayStart) unlistenTrayStart();
    };
  }, []);

  const handleLanguageChange = (lang: SupportedLanguage) => {
    void i18n.changeLanguage(lang);
    void invoke("set_ui_language", { lang }).catch(() => {});
  };

  const handleDismissRecovery = async () => {
    try {
      const next = await invoke<SystemSafetySnapshot>("dismiss_recovery_notice");
      setSafety(next);
    } catch {
      // Ignore outside Tauri runtime.
    }
  };

  const runPlan = useCallback(
    async (pathToPlan: string, selectedCtx: string, selectedKv: KvCacheType) => {
      const trimmed = pathToPlan.trim();
      if (!trimmed) {
        return;
      }
      const targetCtx =
        CONTEXT_OPTIONS.find((opt) => opt.value === selectedCtx)?.tokens ?? null;
      setPlanner({ kind: "loading" });
      try {
        const result = await invoke<PlanModelResponse>("plan_model", {
          modelPath: trimmed,
          targetCtx,
          kvCacheType: selectedKv,
        });
        setPlanner({ kind: "ready", data: result });
        setHardware({ kind: "ready", data: result.hardware });
      } catch (err) {
        setPlanner({
          kind: "error",
          message: err instanceof Error ? err.message : String(err),
        });
      }
    },
    [],
  );

  const handleBrowseModel = async () => {
    try {
      const selected = await open({
        multiple: false,
        directory: false,
        filters: [{ name: "GGUF Models", extensions: ["gguf"] }],
      });
      if (typeof selected === "string" && selected.length > 0) {
        setModelPath(selected);
        void runPlan(selected, ctxOption, kvType);
      }
    } catch (err) {
      setPlanner({
        kind: "error",
        message: err instanceof Error ? err.message : String(err),
      });
    }
  };

  const handleFormSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    void runPlan(modelPath, ctxOption, kvType);
  };

  const unknownText = t("common.unknown");

  return (
    <main className="app-shell">
      <header className="app-header">
        <div>
          <h1 className="app-title">{t("app.title")}</h1>
          <p className="app-subtitle">{t("app.subtitle")}</p>
        </div>

        <div className="lang-switcher" role="group" aria-label={t("language.label")}>
          {SUPPORTED_LANGUAGES.map((lang) => (
            <button
              key={lang}
              type="button"
              className={currentLang === lang ? "lang-btn active" : "lang-btn"}
              aria-pressed={currentLang === lang}
              onClick={() => handleLanguageChange(lang)}
            >
              {t(`language.${lang}`)}
            </button>
          ))}
        </div>
      </header>

      {safety?.last_recovery?.found_pending_entries && !safety.recovery_dismissed && (
        <section className="recovery-banner" role="alert">
          <div className="recovery-banner-header">
            <strong>{t("recovery.title")}</strong>
            <button
              type="button"
              className="btn btn-secondary"
              onClick={() => void handleDismissRecovery()}
            >
              {t("recovery.dismiss")}
            </button>
          </div>
          <p className="recovery-banner-body">
            {safety.last_recovery.dry_run
              ? t("recovery.dryRunMessage")
              : safety.last_recovery.recovered
                ? t("recovery.recoveredMessage")
                : t("recovery.pendingMessage")}
          </p>
          {safety.last_recovery.restored_actions.length > 0 && (
            <ul className="warning-list">
              {safety.last_recovery.restored_actions.map((act, idx) => (
                <li key={`${act.kind}-${idx}`}>{act.summary}</li>
              ))}
            </ul>
          )}
          {safety.last_recovery.warnings.length > 0 && (
            <ul className="warning-list">
              {safety.last_recovery.warnings.map((w, idx) => (
                <li key={`${w.code}-${idx}`}>
                  {t(`safety.warningCodes.${w.code}`, {
                    defaultValue: w.message,
                  })}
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
              onClick={() => setTrayStartNote(false)}
            >
              {t("recovery.dismiss")}
            </button>
          </div>
        </section>
      )}

      <section className="card" aria-labelledby="status-heading">
        <h2 id="status-heading" className="card-title">
          {t("status.heading")}
        </h2>

        {backend.kind === "loading" && (
          <p className="card-muted">{t("status.loading")}</p>
        )}

        {backend.kind === "preview" && (
          <p className="card-muted">{t("status.previewOnly")}</p>
        )}

        {backend.kind === "ready" && (
          <dl className="status-grid">
            <div className="status-item">
              <dt>{t("status.version")}</dt>
              <dd>{backend.info.version}</dd>
            </div>
            <div className="status-item">
              <dt>{t("status.platform")}</dt>
              <dd className="status-platform">
                <span>{backend.info.platform}</span>
                <span
                  className={
                    backend.info.platform_supported ? "badge badge-ok" : "badge badge-warn"
                  }
                >
                  {backend.info.platform_supported
                    ? t("status.supported")
                    : t("status.unsupported")}
                </span>
              </dd>
            </div>
          </dl>
        )}
      </section>

      {backend.kind === "ready" && (
        <>
          <section className="card" aria-labelledby="hardware-heading">
            <div className="card-header-row">
              <h2 id="hardware-heading" className="card-title">
                {t("hardware.heading")}
              </h2>
              <button
                type="button"
                className="btn btn-secondary"
                disabled={hardware.kind === "loading"}
                onClick={() => void loadHardware()}
              >
                {hardware.kind === "loading"
                  ? t("hardware.refreshing")
                  : t("hardware.refresh")}
              </button>
            </div>

            {hardware.kind === "loading" && (
              <p className="card-muted">{t("hardware.loading")}</p>
            )}

            {hardware.kind === "error" && (
              <p className="error-banner" role="alert">
                {t("hardware.error")} {hardware.message}
              </p>
            )}

            {hardware.kind === "ready" && (
              <div className="stack-md">
                <dl className="status-grid">
                  <div className="status-item">
                    <dt>{t("hardware.cpu")}</dt>
                    <dd>
                      {renderDetected(hardware.data.cpu.model, (v) => v, unknownText)}{" "}
                      <span className="muted-inline">({hardware.data.cpu.arch})</span>
                    </dd>
                  </div>
                  <div className="status-item">
                    <dt>{t("hardware.cores")}</dt>
                    <dd>
                      {t("hardware.coresValue", {
                        physical: renderDetected(
                          hardware.data.cpu.physical_cores,
                          String,
                          unknownText,
                        ),
                        logical: renderDetected(
                          hardware.data.cpu.logical_cores,
                          String,
                          unknownText,
                        ),
                      })}
                    </dd>
                  </div>
                  <div className="status-item">
                    <dt>{t("hardware.simd")}</dt>
                    <dd className="mono-text">
                      {hardware.data.cpu.instruction_sets.length > 0
                        ? hardware.data.cpu.instruction_sets.join(", ")
                        : t("common.none")}
                    </dd>
                  </div>
                  <div className="status-item">
                    <dt>{t("hardware.ram")}</dt>
                    <dd>
                      {t("hardware.ramTotalAvailable", {
                        available: renderDetected(
                          hardware.data.ram.available_bytes,
                          formatBytes,
                          unknownText,
                        ),
                        total: renderDetected(
                          hardware.data.ram.total_bytes,
                          formatBytes,
                          unknownText,
                        ),
                      })}
                    </dd>
                  </div>
                  <div className="status-item">
                    <dt>{t("hardware.ramDetails")}</dt>
                    <dd>
                      {t("hardware.ramDetailsValue", {
                        type: renderDetected(
                          hardware.data.ram.memory_type,
                          (v) => v,
                          unknownText,
                        ),
                        speed: renderDetected(
                          hardware.data.ram.speed_mts,
                          String,
                          unknownText,
                        ),
                        channels: renderDetected(
                          hardware.data.ram.channels,
                          String,
                          unknownText,
                        ),
                        modules: renderDetected(
                          hardware.data.ram.module_count,
                          String,
                          unknownText,
                        ),
                      })}
                    </dd>
                  </div>
                  <div className="status-item">
                    <dt>{t("hardware.power")}</dt>
                    <dd>
                      {hardware.data.power.status === "known"
                        ? t(`hardware.powerState.${hardware.data.power.value}`)
                        : t("hardware.powerState.unknown")}
                    </dd>
                  </div>
                  <div className="status-item">
                    <dt>{t("hardware.os")}</dt>
                    <dd>
                      {renderDetected(hardware.data.os.name, (v) => v, unknownText)}
                    </dd>
                  </div>
                </dl>

                <div className="subsection">
                  <h3 className="subsection-title">{t("hardware.gpusHeading")}</h3>
                  {hardware.data.gpus.length === 0 ? (
                    <p className="card-muted">{t("hardware.noGpus")}</p>
                  ) : (
                    <ul className="gpu-list">
                      {hardware.data.gpus.map((gpu, idx) => (
                        <li key={`${gpu.name}-${idx}`} className="gpu-card">
                          <div className="gpu-card-top">
                            <strong>{gpu.name}</strong>
                            <div className="badge-row">
                              <span className="badge badge-neutral">
                                {t(`hardware.gpuKind.${gpu.kind}`)}
                              </span>
                              <span className="badge badge-neutral">
                                {t(`hardware.gpuSource.${gpu.source}`)}
                              </span>
                            </div>
                          </div>
                          <div className="gpu-meta">
                            <span>
                              {t("hardware.vramTotal")}:{" "}
                              {renderDetected(gpu.vram_total_bytes, formatBytes, unknownText)}
                            </span>
                            <span>
                              {t("hardware.vramFree")}:{" "}
                              {renderDetected(gpu.vram_free_bytes, formatBytes, unknownText)}
                            </span>
                            <span>
                              {t("hardware.sharedMem")}:{" "}
                              {renderDetected(
                                gpu.shared_memory_bytes,
                                formatBytes,
                                unknownText,
                              )}
                            </span>
                            <span>
                              {t("hardware.backend")}:{" "}
                              {renderDetected(gpu.backend, (v) => v, unknownText)}
                            </span>
                          </div>
                        </li>
                      ))}
                    </ul>
                  )}
                  {hardware.data.gpu_detection_note && (
                    <p className="note-muted">{hardware.data.gpu_detection_note}</p>
                  )}
                </div>
              </div>
            )}
          </section>

          <section className="card" aria-labelledby="planner-heading">
            <h2 id="planner-heading" className="card-title">
              {t("planner.heading")}
            </h2>
            <p className="card-muted">{t("planner.description")}</p>

            <form className="planner-form" onSubmit={handleFormSubmit}>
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
                    onChange={(e) => setModelPath(e.target.value)}
                    placeholder={t("planner.pathPlaceholder")}
                  />
                  <button
                    type="button"
                    className="btn btn-secondary"
                    onClick={() => void handleBrowseModel()}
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
                    onChange={(e) => setCtxOption(e.target.value)}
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
                    onChange={(e) => setKvType(e.target.value as KvCacheType)}
                  >
                    <option value="f16">f16</option>
                    <option value="q8_0">q8_0</option>
                    <option value="q4_0">q4_0</option>
                  </select>
                </div>

                <div className="control-action">
                  <button
                    type="submit"
                    className="btn btn-primary"
                    disabled={planner.kind === "loading" || modelPath.trim().length === 0}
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
                {t("planner.error")} {planner.message}
              </p>
            )}

            {planner.kind === "ready" && (
              <div className="stack-md plan-results">
                <div className="verdict-banner">
                  <div>
                    <span className={verdictBadgeClass(planner.data.plan.status)}>
                      {t(`planner.verdict.${planner.data.plan.status}`)}
                    </span>
                    <div className="verdict-model-name">
                      {planner.data.model.metadata.name ?? planner.data.model.path}
                    </div>
                  </div>
                  <div className="verdict-metrics">
                    <div>
                      <span className="metric-label">{t("planner.targetContext")}</span>
                      <strong>{formatTokens(planner.data.plan.target_ctx)}</strong>
                    </div>
                    <div>
                      <span className="metric-label">{t("planner.maxContext")}</span>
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
                      <dd>{formatQuantization(planner.data.model.metadata.quantization)}</dd>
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
                      <dd>{formatTokens(planner.data.model.metadata.context_length)}</dd>
                    </div>
                    <div className="status-item">
                      <dt>{t("planner.modelMoe")}</dt>
                      <dd>
                        {planner.data.model.metadata.expert_count &&
                        planner.data.model.metadata.expert_count > 1
                          ? t("planner.modelMoeValue", {
                              experts: planner.data.model.metadata.expert_count,
                              active: planner.data.model.metadata.expert_used_count ?? 0,
                            })
                          : t("common.no")}
                      </dd>
                    </div>
                  </dl>
                </div>

                <div className="breakdown-grid">
                  <div className="breakdown-card">
                    <div className="breakdown-header">
                      <h3 className="subsection-title">{t("planner.ramBreakdown")}</h3>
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
                        <dd>{formatBytes(planner.data.plan.ram.model_weights_bytes)}</dd>
                      </div>
                      <div>
                        <dt>{t("planner.kvCache")}</dt>
                        <dd>{formatBytes(planner.data.plan.ram.kv_cache_bytes)}</dd>
                      </div>
                      <div>
                        <dt>{t("planner.computeBuffers")}</dt>
                        <dd>{formatBytes(planner.data.plan.ram.compute_buffers_bytes)}</dd>
                      </div>
                      <div>
                        <dt>{t("planner.osReserve")}</dt>
                        <dd>{formatBytes(planner.data.plan.ram.os_reserve_bytes)}</dd>
                      </div>
                    </dl>
                  </div>

                  {planner.data.plan.vram && (
                    <div className="breakdown-card">
                      <div className="breakdown-header">
                        <h3 className="subsection-title">
                          {t("planner.vramBreakdown")} ({planner.data.plan.vram.gpu_name})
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
                          required: formatBytes(planner.data.plan.vram.required_bytes),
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
                          <dd>{formatBytes(planner.data.plan.vram.model_weights_bytes)}</dd>
                        </div>
                        <div>
                          <dt>{t("planner.kvCache")}</dt>
                          <dd>{formatBytes(planner.data.plan.vram.kv_cache_bytes)}</dd>
                        </div>
                        <div>
                          <dt>{t("planner.computeBuffers")}</dt>
                          <dd>
                            {formatBytes(planner.data.plan.vram.compute_buffers_bytes)}
                          </dd>
                        </div>
                      </dl>
                    </div>
                  )}
                </div>

                <div className="subsection">
                  <h3 className="subsection-title">{t("planner.recommendations")}</h3>
                  <div className="pill-row">
                    <span className="pill">
                      {t("planner.recMmap")}:{" "}
                      {planner.data.plan.recommendations.suggested_mmap
                        ? t("common.yes")
                        : t("common.no")}
                    </span>
                    <span className="pill">
                      {t("planner.recMlock")}:{" "}
                      {planner.data.plan.recommendations.suggested_mlock
                        ? t("common.yes")
                        : t("common.no")}
                    </span>
                    <span className="pill">
                      {t("planner.recGpuLayers")}:{" "}
                      {planner.data.plan.recommendations.suggested_gpu_layers ??
                        t("common.na")}
                    </span>
                    <span className="pill">
                      {t("planner.recCpuMoe")}:{" "}
                      {planner.data.plan.recommendations.suggested_cpu_moe
                        ? t("common.yes")
                        : t("common.no")}
                    </span>
                  </div>
                </div>

                {planner.data.plan.warnings.length > 0 && (
                  <div className="subsection">
                    <h3 className="subsection-title">{t("planner.warningsHeading")}</h3>
                    <ul className="warning-list">
                      {planner.data.plan.warnings.map((w, idx) => (
                        <li key={`${w.code}-${idx}`}>
                          {t(`planner.warningCodes.${w.code}`, {
                            defaultValue: w.message,
                          })}
                        </li>
                      ))}
                    </ul>
                  </div>
                )}

                {planner.data.plan.alternatives.length > 0 && (
                  <div className="subsection">
                    <h3 className="subsection-title">{t("planner.alternativesHeading")}</h3>
                    <ul className="alt-list">
                      {planner.data.plan.alternatives.map((alt, idx) => (
                        <li key={`${alt.kind}-${idx}`} className="alt-item">
                          <div className="alt-main">
                            <span
                              className={alt.fits ? "badge badge-ok" : "badge badge-err"}
                            >
                              {alt.fits ? t("planner.altFits") : t("planner.altNoFit")}
                            </span>
                            <strong>{t(`planner.altKind.${alt.kind}`)}</strong>
                            <span className="muted-inline">{alt.label}</span>
                          </div>
                          <div className="alt-meta">
                            <span>
                              {t("planner.altRamVram", {
                                ram: formatBytes(alt.estimated_ram_required_bytes),
                              })}
                            </span>
                            {alt.estimated_vram_required_bytes !== null && (
                              <span>
                                · VRAM: {formatBytes(alt.estimated_vram_required_bytes)}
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
          </section>

          <EnginePanel
            modelPath={modelPath}
            onModelPathChange={setModelPath}
            latestPlan={planner.kind === "ready" ? planner.data.plan : null}
            systemTuning={
              safety
                ? {
                    switch_power_plan: safety.switch_power_plan,
                    process_priority: safety.process_priority,
                    dry_run: safety.dry_run,
                  }
                : undefined
            }
            onEngineUpdated={() => {
              void loadHardware();
              void loadSafety();
            }}
          />

          <SystemSafetyPanel
            safety={safety}
            onSafetyChange={setSafety}
            onRefresh={loadSafety}
          />
        </>
      )}
    </main>
  );
}

export default App;
