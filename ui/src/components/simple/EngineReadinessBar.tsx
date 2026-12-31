import {
  AlertTriangle,
  CheckCircle2,
  Cpu,
  Download,
  FolderOpen,
  RefreshCw,
  XCircle,
} from "lucide-react";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";

import type {
  DiscoveredEngine,
  EngineKind,
  InstalledEngineEntry,
  LocalRouterBridgeStatus,
  OllamaDiscoveryInfo,
  ReleaseCatalog,
} from "../../types/speedia";
import { formatBytes, sanitizeDisplayText } from "../../utils/format";

interface EngineReadinessBarProps {
  isOllama: boolean;
  isActive: boolean;
  busyAction: boolean;
  ollamaReady: boolean;
  ollamaInfo: OllamaDiscoveryInfo | null;
  ollamaPort: string;
  refreshingOllama: boolean;
  selectedEngine: DiscoveredEngine | null;
  onEngineKindChange?: (kind: EngineKind) => Promise<void>;
  onBrowseOllamaBinary?: () => Promise<void>;
  onRefreshOllama?: () => Promise<void>;
  onAcceptEngine: (id: string) => Promise<void>;
  onBrowseEngineBinary: () => Promise<void>;
  onCheckReleases: () => Promise<ReleaseCatalog | null>;
  onDownloadRelease: (
    catalog: ReleaseCatalog,
    assetName: string,
  ) => Promise<InstalledEngineEntry | null>;
  routerBridgeStatus?: LocalRouterBridgeStatus | null;
  routerBridgeBusy?: boolean;
  onToggleRouterBridge?: (enabled: boolean) => Promise<void>;
}

export function EngineReadinessBar({
  isOllama,
  isActive,
  busyAction,
  ollamaReady,
  ollamaInfo,
  ollamaPort,
  refreshingOllama,
  selectedEngine,
  onEngineKindChange,
  onBrowseOllamaBinary,
  onRefreshOllama,
  onAcceptEngine,
  onBrowseEngineBinary,
  onCheckReleases,
  onDownloadRelease,
  routerBridgeStatus = null,
  routerBridgeBusy = false,
  onToggleRouterBridge,
}: EngineReadinessBarProps) {
  const { t } = useTranslation();
  const [releases, setReleases] = useState<ReleaseCatalog | null>(null);
  const [selectedAssetName, setSelectedAssetName] = useState("");
  const [confirmAccept, setConfirmAccept] = useState(false);
  const [checkingReleases, setCheckingReleases] = useState(false);
  const [downloading, setDownloading] = useState(false);

  useEffect(() => {
    setConfirmAccept(false);
  }, [selectedEngine?.id]);

  const selectedReleaseAsset =
    releases?.assets.find((a) => a.asset_name === selectedAssetName) ?? null;
  const showRouterBridge = Boolean(
    routerBridgeStatus &&
      (routerBridgeStatus.router_detected || routerBridgeStatus.enabled) &&
      onToggleRouterBridge,
  );

  const handleCheck = async () => {
    setCheckingReleases(true);
    try {
      const cat = await onCheckReleases();
      if (cat) {
        setReleases(cat);
        if (cat.assets.length > 0) {
          setSelectedAssetName(cat.assets[0].asset_name);
        }
      }
    } finally {
      setCheckingReleases(false);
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

  return (
    <section className="card" aria-labelledby="simple-engine-heading">
      <div className="card-header-row">
        <div className="card-title-row">
          <span className="section-icon-box" aria-hidden="true">
            <Cpu size={16} />
          </span>
          <div className="card-title-text">
            <h2 id="simple-engine-heading" className="card-title">
              {t("simple.engineReadyHeading")}
            </h2>
            <p className="card-muted">
              {isOllama
                ? ollamaReady
                  ? ollamaInfo?.version
                    ? t("ollama.readyDescription", {
                        version: sanitizeDisplayText(ollamaInfo.version),
                        count: ollamaInfo.models.length,
                        port: ollamaPort || String(ollamaInfo.port),
                      })
                    : t("ollama.readyUnknownVersion", {
                        count: ollamaInfo?.models.length ?? 0,
                        port: ollamaPort || String(ollamaInfo?.port ?? 11434),
                      })
                  : t("ollama.missingDescription")
                : selectedEngine
                  ? sanitizeDisplayText(selectedEngine.label)
                  : t("simple.engineMissingDescription")}
            </p>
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
                disabled={busyAction || isActive}
                onClick={() => void onEngineKindChange("llama_cpp")}
              >
                {t("engine.backendLlamaCpp")}
              </button>
              <button
                type="button"
                className={isOllama ? "lang-btn active" : "lang-btn"}
                aria-pressed={isOllama}
                disabled={busyAction || isActive}
                onClick={() => void onEngineKindChange("ollama")}
              >
                {t("engine.backendOllama")}
              </button>
            </div>
          )}
          <span
            className={
              isOllama
                ? ollamaReady
                  ? "badge badge-ok"
                  : "badge badge-err"
                : selectedEngine?.accepted
                  ? "badge badge-ok"
                  : selectedEngine
                    ? "badge badge-warn"
                    : "badge badge-err"
            }
          >
            {(isOllama ? ollamaReady : selectedEngine?.accepted) ? (
              <CheckCircle2 size={12} aria-hidden="true" />
            ) : !isOllama && selectedEngine ? (
              <AlertTriangle size={12} aria-hidden="true" />
            ) : (
              <XCircle size={12} aria-hidden="true" />
            )}
            {isOllama
              ? ollamaReady
                ? t("simple.engineReadyBadge")
                : t("simple.engineMissingBadge")
              : selectedEngine?.accepted
                ? t("simple.engineReadyBadge")
                : selectedEngine
                  ? t("simple.engineNeedsAcceptBadge")
                  : t("simple.engineMissingBadge")}
          </span>
        </div>
      </div>

      {(isOllama ||
        (!isOllama && selectedEngine && !selectedEngine.accepted) ||
        (!isOllama && !selectedEngine) ||
        showRouterBridge) && (
        <div className="card-body">
          {isOllama && (
            <div className="stack-sm">
              <div className="engine-actions-bar">
                {onBrowseOllamaBinary && (
                  <button
                    type="button"
                    className="btn btn-secondary btn-sm"
                    onClick={() => void onBrowseOllamaBinary()}
                  >
                    <FolderOpen size={14} aria-hidden="true" />
                    {t("ollama.browseBinaryAction")}
                  </button>
                )}
                {onRefreshOllama && (
                  <button
                    type="button"
                    className="btn btn-secondary btn-sm"
                    disabled={refreshingOllama}
                    onClick={() => void onRefreshOllama()}
                  >
                    <RefreshCw size={14} aria-hidden="true" />
                    {refreshingOllama
                      ? t("ollama.refreshingStatus")
                      : t("ollama.refreshStatusAction")}
                  </button>
                )}
              </div>
            </div>
          )}

          {!isOllama && selectedEngine && !selectedEngine.accepted && (
            <div className="stack-sm">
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
                  <CheckCircle2 size={14} aria-hidden="true" />
                  {t("engine.acceptBinary")}
                </button>
              </div>
            </div>
          )}

          {!isOllama && !selectedEngine && (
            <div className="stack-sm">
              <div className="engine-actions-bar">
                <button
                  type="button"
                  className="btn btn-primary"
                  disabled={checkingReleases}
                  onClick={() => void handleCheck()}
                >
                  <Download size={14} aria-hidden="true" />
                  {checkingReleases
                    ? t("engine.checkingReleases")
                    : t("simple.downloadEngineAction")}
                </button>
                <button
                  type="button"
                  className="btn btn-secondary"
                  onClick={() => void onBrowseEngineBinary()}
                >
                  <FolderOpen size={14} aria-hidden="true" />
                  {t("simple.browseEngineAction")}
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
                        htmlFor="simple-release-asset"
                      >
                        {t("engine.backendSelectLabel")}
                      </label>
                      <select
                        id="simple-release-asset"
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
          )}

          {showRouterBridge && routerBridgeStatus && onToggleRouterBridge && (
            <div className="subsection stack-sm">
              <div className="card-header-row">
                <h3 className="subsection-title">
                  {routerBridgeStatus.router_detected
                    ? t("engine.routerBridge.simpleTitleDetected")
                    : t("engine.routerBridge.simpleTitleEnabled")}
                </h3>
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
              </div>
              <label className="checkbox-row">
                <input
                  id="simple-router-bridge-switch"
                  type="checkbox"
                  role="switch"
                  aria-checked={routerBridgeStatus.enabled}
                  aria-describedby="simple-router-bridge-desc"
                  checked={routerBridgeStatus.enabled}
                  disabled={routerBridgeBusy}
                  onChange={(e) =>
                    void onToggleRouterBridge(e.target.checked)
                  }
                />
                <span>{t("engine.routerBridge.toggleLabel")}</span>
              </label>
              <p id="simple-router-bridge-desc" className="note-muted">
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
        </div>
      )}
    </section>
  );
}
