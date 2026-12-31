import {
  AlertTriangle,
  Check,
  CheckCircle2,
  Copy,
  ExternalLink,
  Layers,
  Play,
  RefreshCw,
  SlidersHorizontal,
  Square,
  Terminal,
  XCircle,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import {
  WebSessionExpiredError,
  type WebModelEntry,
  type WebPanelTransport,
  type WebProfileEntry,
  type WebSessionResponse,
  type WebStatusResponse,
} from "../api/types";
import { type SupportedLanguage } from "../i18n";
import type {
  EngineKind,
  EngineStatus,
  FitStatus,
  LogEntry,
  PartialCacheNotice,
  TelemetrySample,
  TelemetrySnapshot,
} from "../types/speedia";
import {
  formatBytes,
  formatOllamaRunCommand,
  formatTokens,
  isSafeLoopbackEndpoint,
  sanitizeDisplayText,
} from "../utils/format";
import { formatEngineNote, formatUserError } from "../utils/localize";
import { appendTelemetrySample } from "../utils/telemetry";
import { formatTokensPerSec } from "../utils/tuner";
import { TelemetryPanel } from "./TelemetryPanel";
import { BrandLogo } from "./ui/BrandLogo";
import { HeaderMenu } from "./ui/HeaderMenu";
import { OrbiMascot } from "./ui/OrbiMascot";

interface WebPanelViewProps {
  transport: WebPanelTransport;
  session: WebSessionResponse;
}

function statusBadgeClass(status: EngineStatus): string {
  switch (status.state) {
    case "running":
      return "badge badge-ok";
    case "starting":
    case "unhealthy":
      return "badge badge-warn";
    case "failed":
      return "badge badge-err";
    case "stopped":
      return "badge badge-neutral";
  }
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

export function WebPanelView({ transport, session }: WebPanelViewProps) {
  const { t, i18n } = useTranslation();
  const [status, setStatus] = useState<WebStatusResponse | null>(null);
  const [models, setModels] = useState<WebModelEntry[]>([]);
  const [profiles, setProfiles] = useState<WebProfileEntry[]>([]);
  const [partialCache, setPartialCache] = useState<PartialCacheNotice | null>(
    null,
  );
  const [selectedModelId, setSelectedModelId] = useState("");
  const [selectedProfileId, setSelectedProfileId] = useState(
    session.active_profile_id ?? "",
  );
  const [logs, setLogs] = useState<LogEntry[]>([]);
  const [telemetrySnapshot, setTelemetrySnapshot] =
    useState<TelemetrySnapshot | null>(null);
  const [telemetrySamples, setTelemetrySamples] = useState<TelemetrySample[]>(
    [],
  );
  const [telemetryOpen, setTelemetryOpen] = useState(true);
  const [loading, setLoading] = useState(true);
  const [busyAction, setBusyAction] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [sseDisconnected, setSseDisconnected] = useState(false);
  const [sessionExpired, setSessionExpired] = useState(false);
  const [copiedEndpoint, setCopiedEndpoint] = useState(false);

  const logBoxRef = useRef<HTMLDivElement | null>(null);

  const currentLang: SupportedLanguage =
    i18n.resolvedLanguage === "es" ? "es" : "en";

  useEffect(() => {
    document.documentElement.lang = currentLang;
    document.title = `${t("app.title")} — ${t("webPanel.viewBadge")}`;
  }, [currentLang, t]);

  const tRef = useRef(t);
  tRef.current = t;

  const handleError = useCallback((err: unknown) => {
    if (err instanceof WebSessionExpiredError) {
      setSessionExpired(true);
      return;
    }
    const raw = err instanceof Error ? err.message : String(err);
    setErrorMsg(formatUserError(raw, tRef.current));
  }, []);

  const loadAll = useCallback(async () => {
    setLoading(true);
    setErrorMsg(null);
    try {
      const [statusRes, modelsRes, profilesRes, logsRes, telRes] =
        await Promise.all([
          transport.getStatus(),
          transport.getModels(),
          transport.getProfiles(),
          transport.getLogs(),
          transport.getTelemetry(),
        ]);
      setStatus(statusRes);
      setModels(modelsRes.models);
      setProfiles(profilesRes.profiles);
      setPartialCache(profilesRes.partial_cache ?? null);
      setLogs(logsRes.lines);
      setTelemetrySnapshot(telRes);
      setTelemetrySamples(telRes.history.slice(-300));
      setSseDisconnected(false);

      setSelectedModelId((prev) => {
        if (prev && modelsRes.models.some((m) => m.id === prev)) return prev;
        if (
          statusRes.active_model_id &&
          modelsRes.models.some((m) => m.id === statusRes.active_model_id)
        ) {
          return statusRes.active_model_id;
        }
        return modelsRes.models[0]?.id ?? "";
      });
      setSelectedProfileId((prev) => {
        if (prev && profilesRes.profiles.some((p) => p.id === prev)) {
          return prev;
        }
        return (
          profilesRes.active_profile_id || profilesRes.profiles[0]?.id || ""
        );
      });
    } catch (err) {
      handleError(err);
    } finally {
      setLoading(false);
    }
  }, [transport, handleError]);

  useEffect(() => {
    void loadAll();
  }, [loadAll]);

  useEffect(() => {
    if (sessionExpired) return;
    let active = true;
    let checkingSession = false;
    let wasDisconnected = false;
    let unsubscribe: () => void = () => {};
    unsubscribe = transport.subscribeEvents({
      onOpen: () => {
        if (!active) return;
        setSseDisconnected(false);
        if (wasDisconnected) {
          wasDisconnected = false;
          void loadAll();
        }
      },
      onStatus: (next) => {
        setSseDisconnected(false);
        setStatus(next);
      },
      onTelemetry: (sample) => {
        setSseDisconnected(false);
        setTelemetrySamples((prev) => appendTelemetrySample(prev, sample, 300));
      },
      onLog: (entry) => {
        setSseDisconnected(false);
        setLogs((prev) => {
          if (prev.some((existing) => existing.seq === entry.seq)) {
            return prev;
          }
          const next = [...prev, entry];
          return next.length > 200 ? next.slice(next.length - 200) : next;
        });
      },
      onProfileChanged: (ev) => {
        setSseDisconnected(false);
        setSelectedProfileId(ev.active_profile_id);
        void transport
          .getProfiles()
          .then((profilesRes) => {
            if (!active) return;
            setProfiles(profilesRes.profiles);
            setPartialCache(profilesRes.partial_cache ?? null);
            setSelectedProfileId((prev) => {
              if (
                ev.active_profile_id &&
                profilesRes.profiles.some((p) => p.id === ev.active_profile_id)
              ) {
                return ev.active_profile_id;
              }
              if (prev && profilesRes.profiles.some((p) => p.id === prev)) {
                return prev;
              }
              return (
                profilesRes.active_profile_id ||
                profilesRes.profiles[0]?.id ||
                ""
              );
            });
          })
          .catch((err) => {
            if (active) handleError(err);
          });
      },
      onError: () => {
        if (!active || checkingSession) return;
        wasDisconnected = true;
        checkingSession = true;
        void transport
          .getSession()
          .then(() => {
            if (active) setSseDisconnected(true);
          })
          .catch((err) => {
            if (!active) return;
            if (err instanceof WebSessionExpiredError) {
              unsubscribe();
              setSessionExpired(true);
            } else {
              setSseDisconnected(true);
            }
          })
          .finally(() => {
            checkingSession = false;
          });
      },
    });
    return () => {
      active = false;
      unsubscribe();
    };
  }, [transport, sessionExpired, handleError, loadAll]);

  const currentStatus: EngineStatus = status?.status ?? { state: "stopped" };
  const runningEngineKind: EngineKind = status?.engine_kind ?? "llama_cpp";
  const preferredEngineKind: EngineKind =
    status?.preferred_engine_kind ?? "llama_cpp";
  const isActive =
    currentStatus.state === "running" ||
    currentStatus.state === "starting" ||
    currentStatus.state === "unhealthy";
  const ollamaRunning = runningEngineKind === "ollama" && isActive;
  const ollamaPreferred = preferredEngineKind === "ollama";
  const ollamaBlocksControl = ollamaRunning || ollamaPreferred;

  const safeRunningEndpoint = useMemo(() => {
    if (
      currentStatus.state === "running" &&
      isSafeLoopbackEndpoint(currentStatus.endpoint)
    ) {
      return currentStatus.endpoint;
    }
    return null;
  }, [currentStatus]);

  const handleStart = async () => {
    if (!selectedModelId || !selectedProfileId) return;
    setBusyAction(true);
    setErrorMsg(null);
    try {
      const next = await transport.startEngine(
        selectedModelId,
        selectedProfileId,
      );
      setStatus(next);
    } catch (err) {
      handleError(err);
    } finally {
      setBusyAction(false);
    }
  };

  const handleStop = async () => {
    setBusyAction(true);
    setErrorMsg(null);
    try {
      const next = await transport.stopEngine();
      setStatus(next);
    } catch (err) {
      handleError(err);
    } finally {
      setBusyAction(false);
    }
  };

  const handleCopyEndpoint = async (endpoint: string) => {
    try {
      await navigator.clipboard.writeText(endpoint);
      setCopiedEndpoint(true);
      setTimeout(() => setCopiedEndpoint(false), 1800);
    } catch {
      // Ignore clipboard failure.
    }
  };

  const getProfileTitle = (p: WebProfileEntry) =>
    sanitizeDisplayText(
      p.builtin
        ? t(`profiles.builtinNames.${p.goal}`, { defaultValue: p.name })
        : p.name,
    );

  const getProfileSpeedLabel = (p: WebProfileEntry): string => {
    switch (p.speed_source) {
      case "estimated":
        return t("webPanel.speedBadgeEstimated");
      case "partial":
        return partialCache
          ? t("webPanel.speedBadgePartialSteps", {
              done: partialCache.steps_done,
              total: partialCache.steps_total,
            })
          : t("webPanel.speedBadgePartial");
      case "measured":
        return t("webPanel.speedBadgeMeasured");
      case "none":
        return p.is_estimated
          ? t("webPanel.speedBadgeEstimated")
          : t("webPanel.speedBadgeMeasured");
    }
  };

  const formattedLastNote = formatEngineNote(
    status?.last_note,
    status?.last_note_code,
    t,
  );

  if (sessionExpired) {
    return (
      <div className="app-root">
        <div className="app-topbar">
          <header className="app-header">
            <BrandLogo size={30} suffix={t("brand.webTag")} />
            <HeaderMenu
              currentLang={currentLang}
              onLanguageChange={(lang) => void i18n.changeLanguage(lang)}
            />
          </header>
        </div>
        <main id="main-content" className="app-shell">
          <section className="card" role="alert">
            <div className="card-body empty-state">
              <OrbiMascot variant="error" size={84} />
              <h1 className="card-title">{t("webPanel.sessionExpiredTitle")}</h1>
              <p className="card-muted max-w-lg">
                {t("webPanel.sessionExpiredMessage")}
              </p>
            </div>
          </section>
        </main>
      </div>
    );
  }

  return (
    <div className="app-root">
      <a className="skip-link" href="#main-content">
        {t("a11y.skipToContent")}
      </a>

      <div className="app-topbar">
        <header className="app-header">
          <div className="brand-lockup">
            <div className="brand-text-group">
              <div className="badge-row">
                <h1 className="app-title">
                  <BrandLogo size={30} suffix={t("brand.webTag")} />
                </h1>
                <span className="badge badge-ok">{t("webPanel.viewBadge")}</span>
              </div>
              <p className="app-subtitle">
                {t("webPanel.viewSubtitle", {
                  version: session.app_info.version,
                })}
              </p>
            </div>
          </div>

          <div className="header-controls">
            <button
              type="button"
              className="btn btn-secondary btn-sm"
              disabled={loading}
              onClick={() => void loadAll()}
            >
              <RefreshCw size={13} aria-hidden="true" />
              {t("webPanel.refresh")}
            </button>
            <HeaderMenu
              currentLang={currentLang}
              onLanguageChange={(lang) => void i18n.changeLanguage(lang)}
            />
          </div>
        </header>
      </div>

      <main id="main-content" className="app-shell">
        <section className="card">
          <div className="card-body flex items-center gap-3.5">
            <OrbiMascot variant={isActive ? "happy" : "web"} size={48} />
            <p className="card-muted">{t("webPanel.scopeNotice")}</p>
          </div>
        </section>

      {errorMsg && (
        <p className="error-banner" role="alert">
          {errorMsg}
        </p>
      )}

      {sseDisconnected && !sessionExpired && (
        <p className="warning-banner" role="status">
          {t("webPanel.sseDisconnectedNotice")}
        </p>
      )}

      {/* Engine status & quick controls */}
      <section
        id="web-panel-controls"
        className="card"
        aria-labelledby="web-engine-heading"
      >
        <div className="card-header-row">
          <div className="card-title-row">
            <span className="section-icon-box" aria-hidden="true">
              <SlidersHorizontal size={16} />
            </span>
            <div className="card-title-text">
              <h2 id="web-engine-heading" className="card-title">
                {t("webPanel.engineControlHeading")}
              </h2>
              {status?.active_model_name && (
                <p className="card-muted">
                  {t("webPanel.activeModelLabel", {
                    model: sanitizeDisplayText(status.active_model_name),
                  })}
                </p>
              )}
            </div>
          </div>
          <span className={statusBadgeClass(currentStatus)}>
            {t(`engine.status.${currentStatus.state}`)}
          </span>
        </div>

        <div className="card-body stack-sm">

        {models.length === 0 && !isActive && !loading ? (
          <p className="note-muted">{t("webPanel.emptyModelsNotice")}</p>
        ) : (
          <div className="stack-md">
            {models.length > 0 && (
              <div className="controls-row">
                <div className="control-field control-grow">
                  <label className="field-label" htmlFor="web-model-select">
                    {t("webPanel.selectModelLabel")}
                  </label>
                  <select
                    id="web-model-select"
                    className="select-input"
                    disabled={busyAction || models.length === 0}
                    value={selectedModelId}
                    onChange={(e) => setSelectedModelId(e.target.value)}
                  >
                    {models.map((m) => (
                      <option key={m.id} value={m.id}>
                        {sanitizeDisplayText(m.name)} ·{" "}
                        {sanitizeDisplayText(m.quantization_label)} ·{" "}
                        {formatBytes(m.total_size_bytes)}
                      </option>
                    ))}
                  </select>
                </div>

                <div className="control-field control-grow">
                  <label className="field-label" htmlFor="web-profile-select">
                    {t("webPanel.selectProfileLabel")}
                  </label>
                  <select
                    id="web-profile-select"
                    className="select-input"
                    disabled={busyAction || profiles.length === 0}
                    value={selectedProfileId}
                    onChange={(e) => setSelectedProfileId(e.target.value)}
                  >
                    {profiles.map((p) => (
                      <option key={p.id} value={p.id}>
                        {p.bench_tg_tps !== null
                          ? t("webPanel.profileOptionSpeed", {
                              name: getProfileTitle(p),
                              prefix:
                                p.is_estimated || p.speed_source === "estimated"
                                  ? "~"
                                  : "",
                              tg: formatTokensPerSec(p.bench_tg_tps),
                              label: getProfileSpeedLabel(p),
                            })
                          : getProfileTitle(p)}
                      </option>
                    ))}
                  </select>
                </div>
              </div>
            )}

            <div className="engine-actions-bar">
              <button
                type="button"
                className="btn btn-primary"
                disabled={
                  busyAction ||
                  isActive ||
                  ollamaBlocksControl ||
                  Boolean(status?.tuner_running) ||
                  !selectedModelId ||
                  !selectedProfileId
                }
                onClick={() => void handleStart()}
              >
                <Play size={14} aria-hidden="true" />
                {t("simple.launchButton")}
              </button>
              <button
                type="button"
                className="btn btn-secondary"
                disabled={busyAction || !isActive || ollamaBlocksControl}
                onClick={() => void handleStop()}
              >
                <Square size={14} aria-hidden="true" />
                {t("engine.stop")}
              </button>

              {currentStatus.state === "running" && (
                <div className="endpoint-chip">
                  {safeRunningEndpoint && (
                    <span className="mono-text">
                      {runningEngineKind === "llama_cpp"
                        ? t("engine.status.running")
                        : safeRunningEndpoint}
                      {currentStatus.pid
                        ? ` · ${t("telemetry.pidValue", { pid: currentStatus.pid })}`
                        : ""}
                    </span>
                  )}
                  {runningEngineKind === "llama_cpp" &&
                    (status?.chat_proxy_available ?? true) && (
                      <a
                        className="btn btn-secondary btn-sm"
                        href="/chat/"
                        target="_blank"
                        rel="noopener noreferrer"
                      >
                        <ExternalLink size={13} aria-hidden="true" />
                        {t("simple.openChatLink")}
                      </a>
                    )}
                  {runningEngineKind === "ollama" && safeRunningEndpoint && (
                    <button
                      type="button"
                      className="btn btn-secondary btn-sm"
                      onClick={() => void handleCopyEndpoint(safeRunningEndpoint)}
                    >
                      {copiedEndpoint ? (
                        <Check size={13} aria-hidden="true" />
                      ) : (
                        <Copy size={13} aria-hidden="true" />
                      )}
                      {copiedEndpoint
                        ? t("engine.copied")
                        : t("ollama.copyApiUrl")}
                    </button>
                  )}
                </div>
              )}
            </div>

            {currentStatus.state === "running" &&
              runningEngineKind === "ollama" &&
              safeRunningEndpoint && (
                <p className="note-muted mono-text">
                  {t("ollama.chatHint", {
                    command: formatOllamaRunCommand(
                      safeRunningEndpoint,
                      status?.active_model_name,
                      t("ollama.runCommandModelFallback"),
                    ),
                  })}
                </p>
              )}
          </div>
        )}

        <div className="sr-only" role="status" aria-live="polite" aria-atomic="true">
          {copiedEndpoint
            ? t("a11y.copiedAnnouncement")
            : t("a11y.engineStatusAnnouncement", {
                status: t(`engine.status.${currentStatus.state}`),
              })}
        </div>

        {ollamaBlocksControl && (
          <p className="warning-banner" role="status">
            {ollamaRunning
              ? t("webPanel.ollamaRunningStartNotice")
              : t("webPanel.ollamaPreferredStartNotice")}
          </p>
        )}

        {status?.tuner_running && (
          <p className="warning-banner" role="status">
            {t("webPanel.tunerBusyNotice")}
          </p>
        )}

        {formattedLastNote && (
          <p className="note-muted">{formattedLastNote}</p>
        )}

        {status?.safety_warnings && status.safety_warnings.length > 0 && (
          <ul className="warning-list">
            {status.safety_warnings.map((w, idx) => (
              <li key={`${w.code}-${idx}`}>
                {t(`safety.warningCodes.${w.code}`, {
                  defaultValue: sanitizeDisplayText(w.message),
                })}
              </li>
            ))}
          </ul>
        )}
        </div>
      </section>

      {/* Models summary table (opaque IDs, zero filesystem paths) */}
      {models.length > 0 && (
        <section className="card" aria-labelledby="web-models-heading">
          <div className="card-header-row">
            <div className="card-title-row">
              <span className="section-icon-box" aria-hidden="true">
                <Layers size={16} />
              </span>
              <h2 id="web-models-heading" className="card-title">
                {t("models.heading")}
              </h2>
            </div>
          </div>
          <div className="card-body">
          <div
            className="model-table-wrap"
            role="region"
            aria-label={t("models.listRegionLabel")}
            tabIndex={0}
          >
            <ul className="model-list">
              {models.map((m) => (
                <li
                  key={m.id}
                  className={
                    m.id === selectedModelId
                      ? "model-row model-row-selected"
                      : "model-row"
                  }
                >
                  <div className="model-row-main">
                    <div className="model-row-header">
                      <strong className="model-row-title">
                        {sanitizeDisplayText(m.name)}
                      </strong>
                      <div className="badge-row">
                        <span className={fitBadgeClass(m.fit_status)}>
                          {m.fit_status === "fits" && (
                            <CheckCircle2 size={12} aria-hidden="true" />
                          )}
                          {m.fit_status === "fits_tight" && (
                            <AlertTriangle size={12} aria-hidden="true" />
                          )}
                          {m.fit_status === "does_not_fit" && (
                            <XCircle size={12} aria-hidden="true" />
                          )}
                          {t(`planner.verdict.${m.fit_status}`)}
                        </span>
                        <span className="badge badge-neutral mono-text">
                          {sanitizeDisplayText(m.quantization_label)}
                        </span>
                      </div>
                    </div>
                    <div className="model-row-meta">
                      <span>{formatBytes(m.total_size_bytes)}</span>
                      <span>{sanitizeDisplayText(m.architecture)}</span>
                      <span>
                        {t("models.contextLabel", {
                          ctx: formatTokens(m.max_context_tokens),
                        })}
                      </span>
                    </div>
                  </div>
                  <div className="model-row-right">
                    <button
                      type="button"
                      className="btn btn-secondary btn-sm"
                      onClick={() => setSelectedModelId(m.id)}
                    >
                      {m.id === selectedModelId
                        ? t("models.selectedAction")
                        : t("models.selectAction")}
                    </button>
                  </div>
                </li>
              ))}
            </ul>
          </div>
          </div>
        </section>
      )}

      {/* Live Telemetry */}
      <TelemetryPanel
        visible={telemetryOpen}
        onToggleVisible={() => setTelemetryOpen((prev) => !prev)}
        engineActive={isActive}
        snapshot={telemetrySnapshot}
        samples={telemetrySamples}
      />

      {/* Recent Engine Logs */}
      <section className="card" aria-labelledby="web-logs-heading">
        <div className="card-header-row">
          <div className="card-title-row">
            <span className="section-icon-box" aria-hidden="true">
              <Terminal size={16} />
            </span>
            <h2 id="web-logs-heading" className="card-title">
              {t("engine.logsHeading")}
            </h2>
          </div>
        </div>
        <div className="card-body">
        <div
          ref={logBoxRef}
          className="log-viewer"
          role="log"
          aria-live="polite"
          tabIndex={0}
          aria-label={t("engine.logsHeading")}
        >
          {logs.length === 0 ? (
            <span className="card-muted">{t("engine.noLogs")}</span>
          ) : (
            logs.map((entry) => (
              <div key={entry.seq} className={`log-line log-${entry.stream}`}>
                <span className="log-stream-tag">[{entry.stream}]</span>{" "}
                <span>{sanitizeDisplayText(entry.line)}</span>
              </div>
            ))
          )}
        </div>
        </div>
      </section>
      </main>

      <footer className="app-footer">
        <div className="app-footer-inner">
          <div className="stack-xs">
            <BrandLogo size={24} suffix={t("brand.webTag")} />
            <p className="footer-copy">{t("footer.license")}</p>
          </div>
          <div>
            <h2 className="footer-heading">{t("footer.privacyHeading")}</h2>
            <p className="footer-copy">{t("footer.privacyBody")}</p>
          </div>
        </div>
      </footer>
    </div>
  );
}
