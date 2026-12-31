import {
  Check,
  Copy,
  Download,
  FolderOpen,
  RefreshCw,
  Search,
  Terminal,
  Trash2,
} from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import type {
  DiscoveredEngine,
  EngineKind,
  EngineProbeResult,
  EngineRuntimeSnapshot,
  EngineStatus,
  InstalledEngineEntry,
  LocalRouterBridgeStatus,
  LogEntry,
  OllamaDiscoveryInfo,
  ReleaseCatalog,
} from "../types/speedia";
import { formatBytes, sanitizeDisplayText } from "../utils/format";
import {
  formatEngineNote,
  formatSafetyWarning,
  formatUserError,
} from "../utils/localize";

interface EnginePanelProps {
  engines: DiscoveredEngine[];
  selectedEngine: DiscoveredEngine | null;
  customPathInput: string;
  onSelectEngine: (id: string) => Promise<void>;
  onClearCustomPath: () => Promise<void>;
  onBrowseBinary: () => Promise<void>;
  onAcceptEngine: (id: string) => Promise<void>;
  probe: EngineProbeResult | null;
  probing: boolean;
  onProbe: () => Promise<void>;
  onCheckReleases: () => Promise<ReleaseCatalog | null>;
  onDownloadRelease: (
    catalog: ReleaseCatalog,
    assetName: string,
  ) => Promise<InstalledEngineEntry | null>;
  idleMinutes: string;
  onIdleMinutesChange: (val: string) => void;
  autoRestart: boolean;
  onAutoRestartChange: (val: boolean) => void;
  maxRestarts: string;
  onMaxRestartsChange: (val: string) => void;
  requireApiKey?: boolean;
  onRequireApiKeyChange?: (val: boolean) => Promise<void>;
  onCopyApiKey?: () => Promise<boolean>;
  routerBridgeStatus?: LocalRouterBridgeStatus | null;
  routerBridgeBusy?: boolean;
  onToggleRouterBridge?: (enabled: boolean) => Promise<void>;
  snapshot: EngineRuntimeSnapshot | null;
  logs: LogEntry[];
  logFilePath: string;
  onRefreshLogs: () => Promise<void>;
  onClearLogs: () => Promise<void>;
  errorMsg: string | null;
  engineKind?: EngineKind;
  onEngineKindChange?: (kind: EngineKind) => Promise<void>;
  ollamaInfo?: OllamaDiscoveryInfo | null;
  ollamaPort?: string;
  onOllamaPortChange?: (port: string) => void;
  ollamaModel?: string;
  onOllamaModelChange?: (model: string) => void;
  refreshingOllama?: boolean;
  onRefreshOllama?: () => Promise<void>;
  onBrowseOllamaBinary?: () => Promise<void>;
  onClearOllamaBinary?: () => Promise<void>;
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

export function EnginePanel({
  engines,
  selectedEngine,
  customPathInput,
  onSelectEngine,
  onClearCustomPath,
  onBrowseBinary,
  onAcceptEngine,
  probe,
  probing,
  onProbe,
  onCheckReleases,
  onDownloadRelease,
  idleMinutes,
  onIdleMinutesChange,
  autoRestart,
  onAutoRestartChange,
  maxRestarts,
  onMaxRestartsChange,
  requireApiKey = true,
  onRequireApiKeyChange,
  onCopyApiKey,
  routerBridgeStatus = null,
  routerBridgeBusy = false,
  onToggleRouterBridge,
  snapshot,
  logs,
  logFilePath,
  onRefreshLogs,
  onClearLogs,
  errorMsg,
  engineKind = "llama_cpp",
  onEngineKindChange,
  ollamaInfo = null,
  ollamaPort = "11434",
  onOllamaPortChange,
  ollamaModel = "",
  onOllamaModelChange,
  refreshingOllama = false,
  onRefreshOllama,
  onBrowseOllamaBinary,
  onClearOllamaBinary,
}: EnginePanelProps) {
  const { t } = useTranslation();

  const [releases, setReleases] = useState<ReleaseCatalog | null>(null);
  const [fetchingReleases, setFetchingReleases] = useState(false);
  const [selectedAssetName, setSelectedAssetName] = useState("");
  const [confirmAccept, setConfirmAccept] = useState(false);
  const [downloading, setDownloading] = useState(false);
  const [autoScroll, setAutoScroll] = useState(true);
  const [copiedApiKey, setCopiedApiKey] = useState(false);

  const logBoxRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    setConfirmAccept(false);
  }, [selectedEngine?.id]);

  useEffect(() => {
    if (autoScroll && logBoxRef.current) {
      logBoxRef.current.scrollTop = logBoxRef.current.scrollHeight;
    }
  }, [logs, autoScroll]);

  const handleCheck = async () => {
    setFetchingReleases(true);
    try {
      const cat = await onCheckReleases();
      if (cat) {
        setReleases(cat);
        if (cat.assets.length > 0) {
          setSelectedAssetName(cat.assets[0].asset_name);
        }
      }
    } finally {
      setFetchingReleases(false);
    }
  };

  const handleDownload = async () => {
    if (!releases || !selectedAssetName) return;
    setDownloading(true);
    try {
      await onDownloadRelease(releases, selectedAssetName);
    } finally {
      setDownloading(false);
    }
  };

  const selectedReleaseAsset =
    releases?.assets.find((a) => a.asset_name === selectedAssetName) ?? null;

  const currentStatus: EngineStatus = snapshot?.status ?? { state: "stopped" };
  const isActive =
    currentStatus.state === "running" ||
    currentStatus.state === "starting" ||
    currentStatus.state === "unhealthy";
  const isOllama = engineKind === "ollama";

  const formattedLastNote = formatEngineNote(
    snapshot?.last_note,
    snapshot?.last_note_code,
    t,
  );

  return (
    <section className="card" aria-labelledby="engine-heading">
      <div className="card-header-row">
        <div className="card-title-row">
          <span className="section-icon-box" aria-hidden="true">
            <Terminal size={16} />
          </span>
          <div className="card-title-text">
            <h2 id="engine-heading" className="card-title">
              {t("engine.heading")}
            </h2>
            <p className="card-muted">{t("engine.description")}</p>
          </div>
        </div>

        <div className="badge-row">
          {onEngineKindChange && (
            <div
              className="lang-switcher"
              role="group"
              aria-label={t("engine.backendSwitcherLabel")}
            >
              <button
                type="button"
                className={!isOllama ? "lang-btn active" : "lang-btn"}
                aria-pressed={!isOllama}
                disabled={isActive}
                onClick={() => void onEngineKindChange("llama_cpp")}
              >
                {t("engine.backendLlamaCpp")}
              </button>
              <button
                type="button"
                className={isOllama ? "lang-btn active" : "lang-btn"}
                aria-pressed={isOllama}
                disabled={isActive}
                onClick={() => void onEngineKindChange("ollama")}
              >
                {t("engine.backendOllama")}
              </button>
            </div>
          )}
          <span className={statusBadgeClass(currentStatus)}>
            {t(`engine.status.${currentStatus.state}`)}
          </span>
        </div>
      </div>

      <div className="card-body">
      {errorMsg && (
        <p className="error-banner" role="alert">
          {formatUserError(errorMsg, t)}
        </p>
      )}

      <div className="stack-md">
        {(isOllama || ollamaInfo !== null) && (
          <div className="subsection">
            <div className="card-header-row">
              <h3 className="subsection-title">{t("ollama.panelHeading")}</h3>
              <div className="badge-row">
                <span
                  className={
                    ollamaInfo?.installed
                      ? "badge badge-ok"
                      : "badge badge-neutral"
                  }
                >
                  {ollamaInfo?.installed
                    ? ollamaInfo.version
                      ? t("ollama.statusInstalled", {
                          version: sanitizeDisplayText(ollamaInfo.version),
                        })
                      : t("ollama.statusInstalledUnknown")
                    : t("ollama.statusMissing")}
                </span>
                {ollamaInfo?.server_running && (
                  <span className="badge badge-ok">
                    {t("ollama.serverRunningBadge")}
                  </span>
                )}
                {onRefreshOllama && (
                  <button
                    type="button"
                    className="btn btn-secondary"
                    disabled={refreshingOllama}
                    onClick={() => void onRefreshOllama()}
                  >
                    {refreshingOllama
                      ? t("ollama.refreshingStatus")
                      : t("ollama.refreshStatusAction")}
                  </button>
                )}
              </div>
            </div>

            <div className="form-row engine-custom-row">
              <label className="field-label" htmlFor="ollama-binary-input">
                {t("ollama.binaryPathLabel")}
              </label>
              <div className="path-input-group">
                <input
                  id="ollama-binary-input"
                  type="text"
                  readOnly
                  className="text-input"
                  value={ollamaInfo?.binary_path ?? ""}
                  placeholder={t("ollama.binaryPathPlaceholder")}
                />
                {onBrowseOllamaBinary && (
                  <button
                    type="button"
                    className="btn btn-secondary"
                    onClick={() => void onBrowseOllamaBinary()}
                  >
                    {t("engine.browse")}
                  </button>
                )}
                {onClearOllamaBinary && (
                  <button
                    type="button"
                    className="btn btn-secondary"
                    disabled={!ollamaInfo?.binary_path}
                    onClick={() => void onClearOllamaBinary()}
                  >
                    {t("ollama.clearBinaryAction")}
                  </button>
                )}
              </div>
            </div>

            <div className="controls-row">
              <div className="control-field control-grow">
                <label className="field-label" htmlFor="engine-ollama-model">
                  {t("ollama.modelCustomLabel")}
                </label>
                <input
                  id="engine-ollama-model"
                  type="text"
                  className="text-input"
                  value={ollamaModel}
                  placeholder={t("ollama.modelCustomPlaceholder")}
                  onChange={(e) => onOllamaModelChange?.(e.target.value)}
                />
              </div>
              <div className="control-field">
                <label className="field-label" htmlFor="engine-ollama-port">
                  {t("ollama.portLabel")}
                </label>
                <input
                  id="engine-ollama-port"
                  type="number"
                  min={1}
                  max={65535}
                  className="text-input"
                  value={ollamaPort}
                  onChange={(e) => onOllamaPortChange?.(e.target.value)}
                />
              </div>
            </div>

            {ollamaInfo && (
              <p className="note-muted">
                {t("ollama.modelsCountLabel", {
                  count: ollamaInfo.models.length,
                })}
              </p>
            )}
          </div>
        )}

        {/* 1. Engine Discovery & Custom Path */}
        <div className="subsection">
          <h3 className="subsection-title">{t("engine.selectorHeading")}</h3>
          <div className="controls-row">
            <div className="control-field control-grow">
              <label className="field-label" htmlFor="engine-select">
                {t("engine.installedLabel")}
              </label>
              <select
                id="engine-select"
                className="select-input"
                value={selectedEngine?.id ?? ""}
                onChange={(e) => void onSelectEngine(e.target.value)}
              >
                {engines.length === 0 ? (
                  <option value="">{t("engine.noneFound")}</option>
                ) : (
                  engines.map((eng) => (
                    <option key={eng.id} value={eng.id}>
                      {sanitizeDisplayText(eng.label)}
                      {!eng.accepted
                        ? ` (${t("engine.needsAcceptanceTag")})`
                        : ""}
                    </option>
                  ))
                )}
              </select>
            </div>

            <button
              type="button"
              className="btn btn-secondary btn-sm"
              disabled={!selectedEngine || !selectedEngine.accepted || probing}
              onClick={() => void onProbe()}
            >
              <Search size={13} aria-hidden="true" />
              {probing ? t("engine.probing") : t("engine.probe")}
            </button>
          </div>

          {selectedEngine && !selectedEngine.accepted && (
            <div className="stack-sm engine-onboarding-box">
              <p className="note-muted mono-text">
                {t("engine.acceptDetails", {
                  tag: selectedEngine.tag
                    ? sanitizeDisplayText(selectedEngine.tag)
                    : t("common.unknown"),
                  asset: selectedEngine.asset_name
                    ? sanitizeDisplayText(selectedEngine.asset_name)
                    : t("common.unknown"),
                  sha256: selectedEngine.sha256 ?? t("common.unknown"),
                })}
              </p>
              {selectedEngine.companion_asset_name && (
                <p className="note-muted mono-text">
                  {t("engine.companionAcceptDetails", {
                    asset: sanitizeDisplayText(
                      selectedEngine.companion_asset_name,
                    ),
                    sha256:
                      selectedEngine.companion_sha256 ?? t("common.unknown"),
                  })}
                </p>
              )}
              <label className="checkbox-row">
                <input
                  type="checkbox"
                  checked={confirmAccept}
                  onChange={(e) => setConfirmAccept(e.target.checked)}
                />
                <span>{t("engine.acceptCheckbox")}</span>
              </label>
              <div className="engine-actions-bar">
                <button
                  type="button"
                  className="btn btn-primary"
                  disabled={!confirmAccept}
                  onClick={() => void onAcceptEngine(selectedEngine.id)}
                >
                  {t("engine.acceptBinary")}
                </button>
              </div>
            </div>
          )}

          <div className="form-row engine-custom-row">
            <label className="field-label" htmlFor="custom-engine-input">
              {t("engine.customPathLabel")}
            </label>
            <div className="path-input-group">
              <input
                id="custom-engine-input"
                type="text"
                readOnly
                className="text-input"
                value={customPathInput}
                placeholder={t("engine.customPathPlaceholder")}
              />
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                onClick={() => void onBrowseBinary()}
              >
                <FolderOpen size={13} aria-hidden="true" />
                {t("engine.browse")}
              </button>
              <button
                type="button"
                className="btn btn-secondary"
                disabled={!customPathInput}
                onClick={() => void onClearCustomPath()}
              >
                {t("engine.clearPath")}
              </button>
            </div>
          </div>

          {probe && (
            <div className="probe-summary">
              <span>
                <strong>{t("engine.versionLabel")}:</strong>{" "}
                {probe.version ?? t("common.unknown")}
              </span>
              <span>
                <strong>{t("engine.backendsLabel")}:</strong>{" "}
                {probe.backends.join(", ")}
              </span>
              <span>
                <strong>{t("engine.flagsLabel")}:</strong>{" "}
                {probe.supported_flags.flags.length}
              </span>
            </div>
          )}
        </div>

        {/* 2. Download llama.cpp Release */}
        <div className="subsection">
          <div className="card-header-row">
            <h3 className="subsection-title">{t("engine.downloadHeading")}</h3>
            <button
              type="button"
              className="btn btn-secondary btn-sm"
              disabled={fetchingReleases}
              onClick={() => void handleCheck()}
            >
              <Download size={13} aria-hidden="true" />
              {fetchingReleases
                ? t("engine.checkingReleases")
                : t("engine.checkReleases")}
            </button>
          </div>

          {releases && (
            <div className="stack-sm">
              <p className="note-muted">
                {t("engine.releaseTag", {
                  tag: sanitizeDisplayText(releases.tag),
                })}
              </p>

              <div className="controls-row">
                <div className="control-field control-grow">
                  <label
                    className="field-label"
                    htmlFor="release-asset-select"
                  >
                    {t("engine.backendSelectLabel")}
                  </label>
                  <select
                    id="release-asset-select"
                    className="select-input"
                    value={selectedAssetName}
                    onChange={(e) => setSelectedAssetName(e.target.value)}
                  >
                    {releases.assets.map((opt) => (
                      <option key={opt.asset_name} value={opt.asset_name}>
                        {opt.backend_detail.toUpperCase()} —{" "}
                        {sanitizeDisplayText(opt.asset_name)} (
                        {formatBytes(opt.size_bytes)})
                      </option>
                    ))}
                  </select>
                </div>

                <button
                  type="button"
                  className="btn btn-primary"
                  disabled={
                    downloading ||
                    !selectedReleaseAsset ||
                    !selectedReleaseAsset.sha256 ||
                    Boolean(
                      selectedReleaseAsset.companion_asset &&
                        !selectedReleaseAsset.companion_asset.sha256,
                    )
                  }
                  onClick={() => void handleDownload()}
                >
                  {downloading
                    ? t("engine.downloading")
                    : t("engine.downloadInstall")}
                </button>
              </div>

              {selectedReleaseAsset && (
                <div className="stack-sm">
                  <p className="note-muted mono-text">
                    {t("engine.sha256Line", {
                      sha256:
                        selectedReleaseAsset.sha256 ?? t("common.unknown"),
                    })}
                  </p>
                  {(!selectedReleaseAsset.sha256 ||
                    Boolean(
                      selectedReleaseAsset.companion_asset &&
                        !selectedReleaseAsset.companion_asset.sha256,
                    )) && (
                    <p className="warning-banner" role="status">
                      {t("engine.missingSha256Warning")}
                    </p>
                  )}
                  {selectedReleaseAsset.companion_asset && (
                    <p className="note-muted mono-text">
                      {t("engine.companionDownloadDetails", {
                        asset: sanitizeDisplayText(
                          selectedReleaseAsset.companion_asset.asset_name,
                        ),
                        size: formatBytes(
                          selectedReleaseAsset.companion_asset.size_bytes,
                        ),
                        sha256:
                          selectedReleaseAsset.companion_asset.sha256 ??
                          t("common.unknown"),
                      })}
                    </p>
                  )}
                </div>
              )}
            </div>
          )}
        </div>

        {/* 3. Lifecycle Policy */}
        <div className="subsection">
          <h3 className="subsection-title">{t("engine.launchHeading")}</h3>
          <div className="controls-row">
            <div className="control-field">
              <label className="field-label" htmlFor="engine-idle">
                {t("engine.idleMinutesLabel")}
              </label>
              <input
                id="engine-idle"
                type="number"
                min={0}
                className="text-input"
                value={idleMinutes}
                onChange={(e) => onIdleMinutesChange(e.target.value)}
              />
            </div>

            <div className="control-field">
              <label className="field-label" htmlFor="engine-max-restarts">
                {t("engine.maxRestartsLabel")}
              </label>
              <input
                id="engine-max-restarts"
                type="number"
                min={0}
                max={10}
                className="text-input"
                value={maxRestarts}
                onChange={(e) => onMaxRestartsChange(e.target.value)}
              />
            </div>

            <label className="checkbox-row">
              <input
                type="checkbox"
                checked={autoRestart}
                onChange={(e) => onAutoRestartChange(e.target.checked)}
              />
              <span>{t("engine.autoRestartLabel")}</span>
            </label>
          </div>

          {engineKind === "llama_cpp" && onRequireApiKeyChange && (
            <div className="stack-sm">
              <label className="checkbox-row">
                <input
                  id="engine-require-api-key"
                  type="checkbox"
                  checked={requireApiKey}
                  onChange={(e) => void onRequireApiKeyChange(e.target.checked)}
                />
                <span>{t("engine.requireApiKeyLabel")}</span>
              </label>
              {!requireApiKey && (
                <p className="warning-banner" role="note">
                  {t("engine.requireApiKeyDisabledWarning")}
                </p>
              )}
            </div>
          )}

          {routerBridgeStatus && onToggleRouterBridge && (
            <div className="subsection stack-sm">
              <div className="card-header-row">
                <h4 className="subsection-title">
                  {t("engine.routerBridge.advancedHeading")}
                </h4>
                <div className="badge-row">
                  <span
                    className={
                      routerBridgeStatus.enabled
                        ? "badge badge-ok"
                        : "badge badge-neutral"
                    }
                  >
                    {routerBridgeStatus.enabled
                      ? t("engine.routerBridge.statusActive")
                      : t("engine.routerBridge.statusInactive")}
                  </span>
                  <span
                    className={
                      routerBridgeStatus.router_detected
                        ? "badge badge-info"
                        : "badge badge-neutral"
                    }
                  >
                    {routerBridgeStatus.router_detected
                      ? t("engine.routerBridge.detectedBadge")
                      : t("engine.routerBridge.notDetectedBadge")}
                  </span>
                  {routerBridgeStatus.session_file_active && (
                    <span className="badge badge-ok">
                      {t("engine.routerBridge.sessionFileActiveBadge")}
                    </span>
                  )}
                </div>
              </div>
              <label className="checkbox-row">
                <input
                  id="engine-router-bridge-switch"
                  type="checkbox"
                  role="switch"
                  aria-checked={routerBridgeStatus.enabled}
                  aria-describedby="engine-router-bridge-desc"
                  checked={routerBridgeStatus.enabled}
                  disabled={routerBridgeBusy}
                  onChange={(e) =>
                    void onToggleRouterBridge(e.target.checked)
                  }
                />
                <span>{t("engine.routerBridge.toggleLabel")}</span>
              </label>
              <p id="engine-router-bridge-desc" className="note-muted">
                {t("engine.routerBridge.description")}
              </p>
              {routerBridgeStatus.desktop_portable &&
                routerBridgeStatus.enabled && (
                  <p className="note-muted" role="note">
                    {t("engine.routerBridge.portableHint")}
                  </p>
                )}
            </div>
          )}

          {currentStatus.state === "running" && (
            <div className="endpoint-chip">
              <p className="note-muted mono-text">
                {t("simple.runningEndpointPid", {
                  endpoint: sanitizeDisplayText(currentStatus.endpoint),
                  pid: currentStatus.pid ?? "?",
                })}
                {snapshot?.idle_remaining_secs !== null &&
                snapshot?.idle_remaining_secs !== undefined
                  ? ` · ${t("engine.idleCountdown", { secs: snapshot.idle_remaining_secs })}`
                  : ""}
              </p>
              {(snapshot?.engine_kind ?? "llama_cpp") === "llama_cpp" &&
                snapshot?.api_key_protected && (
                  <>
                    <span className="badge badge-ok">
                      {t("engine.apiKeyProtectedBadge")}
                    </span>
                    {onCopyApiKey && (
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
                  </>
                )}
            </div>
          )}
          {(currentStatus.state === "failed" ||
            currentStatus.state === "unhealthy") && (
            <p className="note-muted">
              {sanitizeDisplayText(currentStatus.reason)}
            </p>
          )}
          {formattedLastNote && (
            <p className="note-muted">{formattedLastNote}</p>
          )}

          {snapshot?.safety_warnings && snapshot.safety_warnings.length > 0 && (
            <ul className="warning-list">
              {snapshot.safety_warnings.map((w, idx) => (
                <li key={`${w.code}-${idx}`}>
                  {formatSafetyWarning(w, t)}
                </li>
              ))}
            </ul>
          )}
        </div>

        {/* 4. Engine Logs */}
        <div className="subsection">
          <div className="card-header-row">
            <h3 className="subsection-title">{t("engine.logsHeading")}</h3>
            <div className="badge-row">
              <label className="checkbox-row">
                <input
                  type="checkbox"
                  checked={autoScroll}
                  onChange={(e) => setAutoScroll(e.target.checked)}
                />
                <span>{t("engine.autoScroll")}</span>
              </label>
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                onClick={() => void onRefreshLogs()}
              >
                <RefreshCw size={13} aria-hidden="true" />
                {t("engine.refreshLogs")}
              </button>
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                onClick={() => void onClearLogs()}
              >
                <Trash2 size={13} aria-hidden="true" />
                {t("engine.clearLogs")}
              </button>
            </div>
          </div>

          {logFilePath && (
            <p className="note-muted mono-text">
              {t("engine.logFileLabel")}: {sanitizeDisplayText(logFilePath)}
            </p>
          )}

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
      </div>
      </div>
    </section>
  );
}
