import {
  AlertTriangle,
  BookOpen,
  Check,
  CheckCircle2,
  Copy,
  Cpu,
  Download,
  ExternalLink,
  Feather,
  FolderOpen,
  Play,
  RefreshCw,
  RotateCcw,
  SlidersHorizontal,
  Square,
  Terminal,
  XCircle,
  Zap,
} from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import type {
  CommandPreviewResponse,
  DiscoveredEngine,
  EngineKind,
  EngineRuntimeSnapshot,
  EngineStatus,
  FitStatus,
  InstalledEngineEntry,
  LogEntry,
  ModelScanResult,
  ModelSizeRecommendation,
  OllamaDiscoveryInfo,
  OptimizationGoal,
  PlanModelResponse,
  ProfileCatalogResponse,
  ReleaseCatalog,
  ResolvedProfile,
  SizeFitEstimate,
  TunerRuntimeSnapshot,
  TunerStartOptions,
} from "../types/speedia";
import { getNextRadioIndex, getRadioTabIndex } from "../utils/a11y";
import {
  formatBytes,
  formatOllamaRunCommand,
  formatTokens,
  isSafeLoopbackEndpoint,
  sanitizeDisplayText,
} from "../utils/format";
import {
  formatHeuristicNote,
  formatOmittedFlagReason,
  formatPlanAlternativeLabel,
  formatPlanWarning,
  formatSafetyWarning,
  formatUserError,
} from "../utils/localize";
import { formatTokensPerSec } from "../utils/tuner";
import { ModelExplorerPanel } from "./ModelExplorerPanel";
import { ModelSizeGuidance } from "./ModelSizeGuidance";
import { TunerPanel } from "./TunerPanel";

export interface SimpleModelExplorerProps {
  scanResult: ModelScanResult | null;
  scanning: boolean;
  errorMsg: string | null;
  onAddFolder: () => Promise<void>;
  onRemoveFolder: (folder: string) => Promise<void>;
  onRescan: () => Promise<void>;
  onSelectModel: (path: string) => void;
  onOptimizeModel: (path: string) => Promise<void>;
  onLaunchModel: (path: string) => Promise<void>;
}

interface SimpleModePanelProps {
  modelPath: string;
  onModelPathChange: (path: string) => void;
  onBrowseModel: () => Promise<void>;
  onAnalyzeModel: () => Promise<void>;
  plannerLoading: boolean;
  plannerError: string | null;
  plannerResult: PlanModelResponse | null;
  selectedEngine: DiscoveredEngine | null;
  onAcceptEngine: (id: string) => Promise<void>;
  onBrowseEngineBinary: () => Promise<void>;
  onCheckReleases: () => Promise<ReleaseCatalog | null>;
  onDownloadRelease: (
    catalog: ReleaseCatalog,
    assetName: string,
  ) => Promise<InstalledEngineEntry | null>;
  profilesResponse: ProfileCatalogResponse | null;
  activeProfileId: string;
  onSelectProfile: (profileId: string) => Promise<void>;
  preview: CommandPreviewResponse | null;
  snapshot: EngineRuntimeSnapshot | null;
  logs: LogEntry[];
  onClearLogs: () => Promise<void>;
  onLaunch: () => Promise<void>;
  onStop: () => Promise<void>;
  onRestart: () => Promise<void>;
  busyAction: boolean;
  errorMsg: string | null;
  onSwitchToAdvanced: () => void;
  tunerSnapshot: TunerRuntimeSnapshot | null;
  onStartOptimize: (options: TunerStartOptions) => Promise<void>;
  onCancelOptimize: () => Promise<void>;
  onDiscardCheckpoint: () => Promise<void>;
  onClearBenchCache: () => Promise<void>;
  modelExplorer?: SimpleModelExplorerProps;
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
  sizeRecommendation?: ModelSizeRecommendation | null;
  webPanelRunning?: boolean;
  onOpenWebPanelChat?: () => Promise<void>;
  onCopyApiKey?: () => Promise<boolean>;
}

function sizeFitBadgeClass(estimate: SizeFitEstimate): string {
  switch (estimate) {
    case "fits":
      return "badge badge-ok";
    case "fits_tight":
      return "badge badge-warn";
    case "does_not_fit":
      return "badge badge-err";
    case "unknown":
      return "badge badge-neutral";
  }
}

function sizeFitLabelKey(estimate: SizeFitEstimate): string {
  switch (estimate) {
    case "fits":
      return "ollama.sizeEstimateFits";
    case "fits_tight":
      return "ollama.sizeEstimateTight";
    case "does_not_fit":
      return "ollama.sizeEstimateDoesNotFit";
    case "unknown":
      return "ollama.sizeEstimateUnknown";
  }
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

export function SimpleModePanel({
  modelPath,
  onModelPathChange,
  onBrowseModel,
  onAnalyzeModel,
  plannerLoading,
  plannerError,
  plannerResult,
  selectedEngine,
  onAcceptEngine,
  onBrowseEngineBinary,
  onCheckReleases,
  onDownloadRelease,
  profilesResponse,
  activeProfileId,
  onSelectProfile,
  preview,
  snapshot,
  logs,
  onClearLogs,
  onLaunch,
  onStop,
  onRestart,
  busyAction,
  errorMsg,
  onSwitchToAdvanced,
  tunerSnapshot,
  onStartOptimize,
  onCancelOptimize,
  onDiscardCheckpoint,
  onClearBenchCache,
  modelExplorer,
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
  sizeRecommendation = null,
  webPanelRunning = false,
  onOpenWebPanelChat,
  onCopyApiKey,
}: SimpleModePanelProps) {
  const { t } = useTranslation();
  const [releases, setReleases] = useState<ReleaseCatalog | null>(null);
  const [selectedAssetName, setSelectedAssetName] = useState("");
  const [confirmAccept, setConfirmAccept] = useState(false);
  const [checkingReleases, setCheckingReleases] = useState(false);

  useEffect(() => {
    setConfirmAccept(false);
  }, [selectedEngine?.id]);

  const selectedReleaseAsset =
    releases?.assets.find((a) => a.asset_name === selectedAssetName) ?? null;
  const [downloading, setDownloading] = useState(false);
  const [copiedCommand, setCopiedCommand] = useState(false);
  const [copiedEndpoint, setCopiedEndpoint] = useState(false);
  const [copiedApiKey, setCopiedApiKey] = useState(false);
  const [showLogs, setShowLogs] = useState(false);
  const profileRadioRefs = useRef<(HTMLButtonElement | null)[]>([]);

  const isOllama = engineKind === "ollama";
  const ollamaReady = Boolean(ollamaInfo?.installed);
  const selectedOllamaModelInfo = useMemo(
    () =>
      ollamaInfo?.models.find((m) => m.name === ollamaModel.trim()) ?? null,
    [ollamaInfo, ollamaModel],
  );
  const selectedOllamaFitEstimate: SizeFitEstimate =
    selectedOllamaModelInfo?.size_fit_estimate ?? "unknown";
  const currentStatus: EngineStatus = snapshot?.status ?? { state: "stopped" };
  const runningEngineKind: EngineKind = snapshot?.engine_kind ?? "llama_cpp";
  const safeRunningEndpoint =
    currentStatus.state === "running" &&
    isSafeLoopbackEndpoint(currentStatus.endpoint)
      ? currentStatus.endpoint
      : null;
  const isActive =
    currentStatus.state === "running" ||
    currentStatus.state === "starting" ||
    currentStatus.state === "unhealthy";

  const builtinProfiles = useMemo(
    () => (profilesResponse?.profiles ?? []).filter((r) => r.profile.builtin),
    [profilesResponse],
  );
  const selectedBuiltinIndex = useMemo(
    () => builtinProfiles.findIndex((item) => item.profile.id === activeProfileId),
    [builtinProfiles, activeProfileId],
  );
  const customProfiles = useMemo(
    () => (profilesResponse?.profiles ?? []).filter((r) => !r.profile.builtin),
    [profilesResponse],
  );

  const activeResolved: ResolvedProfile | null = useMemo(() => {
    const list = profilesResponse?.profiles ?? [];
    return (
      list.find((r) => r.profile.id === activeProfileId) ?? list[0] ?? null
    );
  }, [profilesResponse, activeProfileId]);

  const activeGoal: OptimizationGoal =
    activeResolved?.profile.goal ?? "fast";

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

  const getProfileTitle = (entry: ResolvedProfile) =>
    sanitizeDisplayText(
      entry.profile.builtin
        ? t(`profiles.builtinNames.${entry.profile.goal}`, {
            defaultValue: entry.profile.name,
          })
        : entry.profile.name,
    );

  const getProfileDesc = (entry: ResolvedProfile) =>
    sanitizeDisplayText(
      entry.profile.builtin
        ? t(`profiles.builtinDescriptions.${entry.profile.goal}`, {
            defaultValue: entry.profile.description ?? "",
          })
        : (entry.profile.description ?? t("profiles.customDescription")),
    );

  return (
    <div className="stack-md">
      {/* Engine Readiness Bar */}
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
          (!isOllama && !selectedEngine)) && (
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
          </div>
        )}
      </section>

      {/* Step 1: Choose Model */}
      {isOllama ? (
        <section className="card" aria-labelledby="simple-step1-heading">
          <div className="card-header-row">
            <div className="card-title-row">
              <span className="step-num-badge" aria-hidden="true">1</span>
              <div className="card-title-text">
                <h2 id="simple-step1-heading" className="card-title step-card-title">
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
              <label className="field-label" htmlFor="simple-ollama-model-select">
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
      ) : (
        <section className="card" aria-labelledby="simple-step1-heading">
        <div className="card-header-row">
          <div className="card-title-row">
            <span className="step-num-badge" aria-hidden="true">1</span>
            <div className="card-title-text">
              <h2 id="simple-step1-heading" className="card-title step-card-title">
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
      )}

      {/* Step 2: Choose Profile */}
      <section className="card" aria-labelledby="simple-step2-heading">
        <div className="card-header-row">
          <div className="card-title-row">
            <span className="step-num-badge" aria-hidden="true">2</span>
            <div className="card-title-text">
              <h2 id="simple-step2-heading" className="card-title step-card-title">
                {t("simple.step2Heading")}
              </h2>
              <p className="card-muted">{t("simple.step2Description")}</p>
            </div>
          </div>
          <button
            type="button"
            className="btn btn-secondary btn-sm"
            onClick={onSwitchToAdvanced}
          >
            <SlidersHorizontal size={13} aria-hidden="true" />
            {t("simple.customizeAdvanced")}
          </button>
        </div>

        <div className="card-body">

        {!isOllama && profilesResponse?.partial_cache && (
          <p className="warning-banner" role="status">
            {t("profiles.partialCacheNotice", {
              done: profilesResponse.partial_cache.steps_done,
              total: profilesResponse.partial_cache.steps_total,
            })}
          </p>
        )}

        {!isOllama &&
          profilesResponse?.model &&
          !profilesResponse.partial_cache &&
          builtinProfiles.length > 0 &&
          builtinProfiles.every((entry) => entry.profile.bench_result === null) && (
            <p className="note-muted">{t("profiles.heuristicNoCacheNotice")}</p>
          )}

        <div className="profile-card-grid" role="radiogroup" aria-label={t("simple.step2Heading")}>
          {builtinProfiles.map((entry, idx) => {
            const selected = entry.profile.id === activeProfileId;
            return (
              <button
                key={entry.profile.id}
                ref={(el) => {
                  profileRadioRefs.current[idx] = el;
                }}
                type="button"
                role="radio"
                aria-checked={selected}
                tabIndex={getRadioTabIndex(idx, selectedBuiltinIndex)}
                className={
                  selected ? "profile-card profile-card-active" : "profile-card"
                }
                onClick={() => void onSelectProfile(entry.profile.id)}
                onKeyDown={(e) => {
                  const nextIdx = getNextRadioIndex(
                    idx,
                    builtinProfiles.length,
                    e.key,
                  );
                  if (nextIdx === null) return;
                  e.preventDefault();
                  const nextEntry = builtinProfiles[nextIdx];
                  if (nextEntry) {
                    profileRadioRefs.current[nextIdx]?.focus();
                    void onSelectProfile(nextEntry.profile.id);
                  }
                }}
              >
                <div className="profile-card-top">
                  <strong className="inline-flex items-center gap-1.5">
                    {entry.profile.goal === "fast" && (
                      <Zap size={14} className="text-accent" aria-hidden="true" />
                    )}
                    {entry.profile.goal === "long_context" && (
                      <BookOpen size={14} className="text-accent" aria-hidden="true" />
                    )}
                    {entry.profile.goal === "lightweight" && (
                      <Feather size={14} className="text-accent" aria-hidden="true" />
                    )}
                    {getProfileTitle(entry)}
                  </strong>
                  {!isOllama && (
                    <div className="badge-row">
                      {entry.profile.bench_result && (
                        <span
                          className={
                            entry.profile.bench_result.is_estimated
                              ? "badge badge-neutral"
                              : "badge badge-ok"
                          }
                        >
                          {t("simple.profileSpeedBadge", {
                            prefix: entry.profile.bench_result.is_estimated
                              ? "~"
                              : "",
                            tg: formatTokensPerSec(
                              entry.profile.bench_result.tg_tokens_per_sec,
                            ),
                            tag: entry.profile.bench_result.is_estimated
                              ? t("tuner.estimatedTag")
                              : t("tuner.measuredTag"),
                          })}
                        </span>
                      )}
                      {entry.plan && (
                        <span className={fitBadgeClass(entry.plan.status)}>
                          {t(`planner.verdict.${entry.plan.status}`)}
                        </span>
                      )}
                    </div>
                  )}
                </div>
                <p className="profile-card-desc">{getProfileDesc(entry)}</p>
                {isOllama ? (
                  <div className="profile-card-metrics mono-text">
                    <span>
                      {t("ollama.ollamaProfileCtx", {
                        value: entry.profile.config.ctx_size
                          ? formatTokens(entry.profile.config.ctx_size)
                          : t("engine.autoPlaceholder"),
                      })}
                    </span>
                    <span>
                      {t("simple.metricKv", {
                        value: entry.profile.config.cache_type_k ?? "f16",
                      })}
                    </span>
                    <span>
                      {t("ollama.ollamaProfileFa", {
                        value:
                          entry.profile.config.flash_attn ??
                          t("engine.autoPlaceholder"),
                      })}
                    </span>
                  </div>
                ) : (
                  <div className="profile-card-metrics mono-text">
                    <span>
                      {t("simple.metricThreads", {
                        value:
                          entry.profile.config.threads ??
                          t("engine.autoPlaceholder"),
                      })}
                    </span>
                    <span>
                      {t("simple.metricCtx", {
                        value: entry.profile.config.ctx_size
                          ? formatTokens(entry.profile.config.ctx_size)
                          : t("engine.autoPlaceholder"),
                      })}
                    </span>
                    <span>
                      {t("simple.metricNgl", {
                        value:
                          entry.profile.config.gpu_layers ??
                          t("engine.autoPlaceholder"),
                      })}
                    </span>
                    <span>
                      {t("simple.metricKv", {
                        value: entry.profile.config.cache_type_k ?? "f16",
                      })}
                    </span>
                  </div>
                )}
              </button>
            );
          })}
        </div>

        {customProfiles.length > 0 && (
          <div className="subsection custom-profiles-row">
            <h3 className="subsection-title">{t("profiles.customHeading")}</h3>
            <div className="pill-row">
              {customProfiles.map((entry) => {
                const selected = entry.profile.id === activeProfileId;
                return (
                  <button
                    key={entry.profile.id}
                    type="button"
                    className={
                      selected ? "btn btn-primary" : "btn btn-secondary"
                    }
                    aria-pressed={selected}
                    onClick={() => void onSelectProfile(entry.profile.id)}
                  >
                    {sanitizeDisplayText(entry.profile.name)}
                  </button>
                );
              })}
            </div>
          </div>
        )}

        {!isOllama && activeResolved && activeResolved.notes.length > 0 && (
          <ul className="warning-list heuristic-notes-list">
            {activeResolved.notes.map((note, idx) => (
              <li key={`${note.code}-${idx}`}>
                {formatHeuristicNote(note, t)}
              </li>
            ))}
          </ul>
        )}

        {isOllama ? (
          <p className="note-muted">{t("ollama.autotuneNote")}</p>
        ) : (
          <TunerPanel
            compact
            modelPath={modelPath}
            hasAcceptedEngine={Boolean(selectedEngine?.accepted)}
            goal={activeGoal}
            snapshot={tunerSnapshot}
            onStartOptimize={onStartOptimize}
            onCancelOptimize={onCancelOptimize}
            onDiscardCheckpoint={onDiscardCheckpoint}
            onClearCache={onClearBenchCache}
            onSelectProfile={onSelectProfile}
          />
        )}
        </div>
      </section>

      {/* Step 3: Launch & Command Transparency */}
      <section className="card" aria-labelledby="simple-step3-heading">
        <div className="card-header-row">
          <div className="card-title-row">
            <span className="step-num-badge" aria-hidden="true">3</span>
            <div className="card-title-text">
              <h2 id="simple-step3-heading" className="card-title step-card-title">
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
              {safeRunningEndpoint && runningEngineKind === "llama_cpp" && (
                webPanelRunning && onOpenWebPanelChat ? (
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
                )
              )}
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
                  onClick={() => void handleCopy(safeRunningEndpoint, "endpoint")}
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
        {!isOllama && selectedEngine?.accepted && modelPath.trim().length === 0 && (
          <p className="note-muted">{t("simple.launchDisabledNoModel")}</p>
        )}
        {isActive && (
          <p className="note-muted">{t("simple.launchDisabledAlreadyRunning")}</p>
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
                  <div key={entry.seq} className={`log-line log-${entry.stream}`}>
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
      <div className="sr-only" role="status" aria-live="polite" aria-atomic="true">
        {copiedCommand || copiedEndpoint
          ? t("a11y.copiedAnnouncement")
          : t("a11y.engineStatusAnnouncement", {
              status: t(`engine.status.${currentStatus.state}`),
            })}
      </div>
    </div>
  );
}
