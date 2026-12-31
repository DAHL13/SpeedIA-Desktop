import {
  Check,
  CheckCircle2,
  Copy,
  ExternalLink,
  Play,
  RotateCcw,
  Square,
  Terminal,
} from "lucide-react";
import { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";

import type {
  CommandPreviewResponse,
  DiscoveredEngine,
  EngineKind,
  EngineRuntimeSnapshot,
  EngineStatus,
  LogEntry,
} from "../../types/speedia";
import {
  formatOllamaRunCommand,
  isSafeLoopbackEndpoint,
  sanitizeDisplayText,
} from "../../utils/format";
import {
  formatOmittedFlagReason,
  formatSafetyWarning,
  formatUserError,
} from "../../utils/localize";
import { statusBadgeClass } from "./helpers";

interface LaunchStepProps {
  isOllama: boolean;
  isActive: boolean;
  ollamaReady: boolean;
  engineKind: EngineKind;
  selectedEngine: DiscoveredEngine | null;
  modelPath: string;
  currentStatus: EngineStatus;
  snapshot: EngineRuntimeSnapshot | null;
  preview: CommandPreviewResponse | null;
  logs: LogEntry[];
  onClearLogs: () => Promise<void>;
  onLaunch: () => Promise<void>;
  onStop: () => Promise<void>;
  onRestart: () => Promise<void>;
  busyAction: boolean;
  errorMsg: string | null;
  webPanelRunning: boolean;
  onOpenWebPanelChat?: () => Promise<void>;
  onCopyApiKey?: () => Promise<boolean>;
}

export function LaunchStep({
  isOllama,
  isActive,
  ollamaReady,
  engineKind,
  selectedEngine,
  modelPath,
  currentStatus,
  snapshot,
  preview,
  logs,
  onClearLogs,
  onLaunch,
  onStop,
  onRestart,
  busyAction,
  errorMsg,
  webPanelRunning,
  onOpenWebPanelChat,
  onCopyApiKey,
}: LaunchStepProps) {
  const { t } = useTranslation();
  const [copiedCommand, setCopiedCommand] = useState(false);
  const [copiedEndpoint, setCopiedEndpoint] = useState(false);
  const [copiedApiKey, setCopiedApiKey] = useState(false);
  const [showLogs, setShowLogs] = useState(false);

  const runningEngineKind: EngineKind = snapshot?.engine_kind ?? "llama_cpp";
  const safeRunningEndpoint =
    currentStatus.state === "running" &&
    isSafeLoopbackEndpoint(currentStatus.endpoint)
      ? currentStatus.endpoint
      : null;

  const displayedCommand = useMemo(() => {
    const raw =
      isActive && snapshot?.command_line
        ? snapshot.command_line
        : (preview?.command_line ?? "");
    return sanitizeDisplayText(raw);
  }, [isActive, snapshot?.command_line, preview?.command_line]);

  const commandMatchesExecuted = Boolean(
    isActive &&
      snapshot?.command_line &&
      preview?.command_line &&
      snapshot.command_line === preview.command_line,
  );

  const handleCopy = async (text: string, which: "command" | "endpoint") => {
    if (!text) return;
    try {
      await navigator.clipboard.writeText(text);
      if (which === "command") {
        setCopiedCommand(true);
        setTimeout(() => setCopiedCommand(false), 1800);
      } else {
        setCopiedEndpoint(true);
        setTimeout(() => setCopiedEndpoint(false), 1800);
      }
    } catch {
      // Ignore clipboard failure in restricted views.
    }
  };

  return (
    <>
      <section className="card" aria-labelledby="simple-step3-heading">
        <div className="card-header-row">
          <div className="card-title-row">
            <span className="step-num-badge" aria-hidden="true">
              3
            </span>
            <div className="card-title-text">
              <h2
                id="simple-step3-heading"
                className="card-title step-card-title"
              >
                {t("simple.step3Heading")}
              </h2>
              <p className="card-muted">
                {isOllama
                  ? t("ollama.step3Description")
                  : t("simple.step3Description")}
              </p>
            </div>
          </div>
          <span className={statusBadgeClass(currentStatus)}>
            {t(`engine.status.${currentStatus.state}`)}
          </span>
        </div>

        <div className="card-body">
          {errorMsg && (
            <p className="error-banner" role="alert">
              {formatUserError(errorMsg, t)}
            </p>
          )}

          <div className="engine-actions-bar">
            <button
              type="button"
              className="btn btn-primary"
              disabled={
                busyAction ||
                isActive ||
                (isOllama
                  ? !ollamaReady
                  : !selectedEngine ||
                    !selectedEngine.accepted ||
                    modelPath.trim().length === 0)
              }
              onClick={() => void onLaunch()}
            >
              <Play size={14} aria-hidden="true" />
              {t("simple.launchButton")}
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

            {currentStatus.state === "running" && (
              <div className="endpoint-chip">
                <span className="mono-text">
                  {t("simple.runningEndpointPid", {
                    endpoint: sanitizeDisplayText(currentStatus.endpoint),
                    pid: currentStatus.pid ?? "?",
                  })}
                </span>
                {safeRunningEndpoint &&
                  runningEngineKind === "llama_cpp" &&
                  (webPanelRunning && onOpenWebPanelChat ? (
                    <button
                      type="button"
                      className="btn btn-secondary btn-sm"
                      onClick={() => void onOpenWebPanelChat()}
                    >
                      <ExternalLink size={13} aria-hidden="true" />
                      {t("simple.openChatLink")}
                    </button>
                  ) : (
                    <a
                      className="btn btn-secondary btn-sm"
                      href={safeRunningEndpoint}
                      target="_blank"
                      rel="noopener noreferrer"
                    >
                      <ExternalLink size={13} aria-hidden="true" />
                      {t("simple.openChatLink")}
                    </a>
                  ))}
                {safeRunningEndpoint &&
                  runningEngineKind === "llama_cpp" &&
                  snapshot?.api_key_protected &&
                  onCopyApiKey && (
                    <button
                      type="button"
                      className="btn btn-secondary btn-sm"
                      onClick={() => {
                        void onCopyApiKey().then((ok) => {
                          if (ok) {
                            setCopiedApiKey(true);
                            setTimeout(() => setCopiedApiKey(false), 1800);
                          }
                        });
                      }}
                    >
                      {copiedApiKey ? (
                        <Check size={13} aria-hidden="true" />
                      ) : (
                        <Copy size={13} aria-hidden="true" />
                      )}
                      {copiedApiKey
                        ? t("engine.apiKeyCopied")
                        : t("engine.copyApiKey")}
                    </button>
                  )}
                {safeRunningEndpoint && (
                  <button
                    type="button"
                    className="btn btn-secondary btn-sm"
                    onClick={() =>
                      void handleCopy(safeRunningEndpoint, "endpoint")
                    }
                  >
                    {copiedEndpoint ? (
                      <Check size={13} aria-hidden="true" />
                    ) : (
                      <Copy size={13} aria-hidden="true" />
                    )}
                    {copiedEndpoint
                      ? t("engine.copied")
                      : runningEngineKind === "ollama"
                        ? t("ollama.copyApiUrl")
                        : t("simple.copyEndpoint")}
                  </button>
                )}
              </div>
            )}

            {(currentStatus.state === "failed" ||
              currentStatus.state === "unhealthy") && (
              <span className="muted-inline">
                {sanitizeDisplayText(currentStatus.reason)}
              </span>
            )}
          </div>

          {currentStatus.state === "running" &&
            runningEngineKind === "ollama" &&
            safeRunningEndpoint && (
              <p className="note-muted mono-text">
                {t("ollama.chatHint", {
                  command: formatOllamaRunCommand(
                    safeRunningEndpoint,
                    snapshot?.active_model,
                    t("ollama.runCommandModelFallback"),
                  ),
                })}
              </p>
            )}

          {isOllama && !ollamaReady && (
            <p className="note-muted">{t("ollama.launchDisabledNoBinary")}</p>
          )}
          {!isOllama && !selectedEngine && (
            <p className="note-muted">{t("simple.launchDisabledNoEngine")}</p>
          )}
          {!isOllama && selectedEngine && !selectedEngine.accepted && (
            <p className="note-muted">
              {t("simple.launchDisabledUnacceptedEngine")}
            </p>
          )}
          {!isOllama &&
            selectedEngine?.accepted &&
            modelPath.trim().length === 0 && (
              <p className="note-muted">{t("simple.launchDisabledNoModel")}</p>
            )}
          {isActive && (
            <p className="note-muted">
              {t("simple.launchDisabledAlreadyRunning")}
            </p>
          )}

          <div className="subsection">
            <div className="card-header-row">
              <div className="alt-main">
                <h3 className="subsection-title inline-flex items-center gap-1.5">
                  <Terminal size={14} aria-hidden="true" />
                  {t("engine.commandHeading")}
                </h3>
                {commandMatchesExecuted && (
                  <span className="badge badge-ok">
                    <CheckCircle2 size={12} aria-hidden="true" />
                    {t("simple.commandVerifiedMatch")}
                  </span>
                )}
              </div>
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                disabled={!displayedCommand}
                onClick={() => void handleCopy(displayedCommand, "command")}
              >
                {copiedCommand ? (
                  <Check size={13} aria-hidden="true" />
                ) : (
                  <Copy size={13} aria-hidden="true" />
                )}
                {copiedCommand ? t("engine.copied") : t("engine.copyCommand")}
              </button>
            </div>
            <pre
              className="command-box"
              tabIndex={0}
              role="region"
              aria-label={t("engine.commandHeading")}
            >
              {displayedCommand || t("engine.commandEmpty")}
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

            {snapshot?.safety_warnings &&
              snapshot.safety_warnings.length > 0 && (
                <ul className="warning-list">
                  {snapshot.safety_warnings.map((w, idx) => (
                    <li key={`${w.code}-${idx}`}>
                      {formatSafetyWarning(w, t)}
                    </li>
                  ))}
                </ul>
              )}
          </div>

          <div className="subsection">
            <div className="card-header-row">
              <button
                type="button"
                className="btn btn-secondary"
                aria-expanded={showLogs}
                onClick={() => setShowLogs((prev) => !prev)}
              >
                {showLogs ? t("simple.hideLogs") : t("simple.showLogs")} (
                {logs.length})
              </button>
              {showLogs && (
                <button
                  type="button"
                  className="btn btn-secondary"
                  onClick={() => void onClearLogs()}
                >
                  {t("engine.clearLogs")}
                </button>
              )}
            </div>
            {showLogs && (
              <div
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
                    <div
                      key={entry.seq}
                      className={`log-line log-${entry.stream}`}
                    >
                      <span className="log-stream-tag">[{entry.stream}]</span>{" "}
                      <span>{sanitizeDisplayText(entry.line)}</span>
                    </div>
                  ))
                )}
              </div>
            )}
          </div>
        </div>
      </section>
      <div
        className="sr-only"
        role="status"
        aria-live="polite"
        aria-atomic="true"
      >
        {copiedCommand || copiedEndpoint
          ? t("a11y.copiedAnnouncement")
          : t("a11y.engineStatusAnnouncement", {
              status: t(`engine.status.${currentStatus.state}`),
            })}
      </div>
    </>
  );
}
