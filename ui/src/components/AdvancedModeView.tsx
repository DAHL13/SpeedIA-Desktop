import {
  Activity,
  AlertTriangle,
  CheckCircle2,
  Cpu,
  FolderSearch,
  Globe,
  HardDrive,
  Info,
  ShieldCheck,
  SlidersHorizontal,
  Sparkles,
  Terminal,
} from "lucide-react";
import { useTranslation } from "react-i18next";

import type { DesktopTransport, WebPanelStatusSnapshot } from "../api";
import type { SupportedLanguage } from "../i18n";
import type {
  AppInfo,
  CommandPreviewResponse,
  DiscoveredEngine,
  EngineConfig,
  EngineKind,
  EngineProbeResult,
  EngineRuntimeSnapshot,
  ImportedBenchReportPreview,
  InstalledEngineEntry,
  KvCacheType,
  LocalRouterBridgeStatus,
  LogEntry,
  ModelScanResult,
  ModelSizeRecommendation,
  OllamaDiscoveryInfo,
  OptimizationGoal,
  ParamCatalog,
  ProfileCatalogResponse,
  ReleaseCatalog,
  SystemSafetySnapshot,
  TelemetrySample,
  TelemetrySnapshot,
  TunerRuntimeSnapshot,
  TunerStartOptions,
} from "../types/speedia";
import { AdvancedParamsPanel } from "./AdvancedParamsPanel";
import { EnginePanel } from "./EnginePanel";
import { HardwareCard, type HardwareState } from "./HardwareCard";
import { ModelExplorerPanel } from "./ModelExplorerPanel";
import { PlannerCard, type PlannerState } from "./PlannerCard";
import { SystemSafetyPanel } from "./SystemSafetyPanel";
import { TelemetryPanel } from "./TelemetryPanel";
import { TunerPanel } from "./TunerPanel";
import { WebPanelSettingsPanel } from "./WebPanelSettingsPanel";

interface AdvancedModeViewProps {
  appInfo: AppInfo;
  desktop: DesktopTransport;
  currentLang: SupportedLanguage;
  engineKind: EngineKind;
  engineActive: boolean;
  engines: DiscoveredEngine[];
  selectedEngine: DiscoveredEngine | null;
  customPathInput: string;
  probe: EngineProbeResult | null;
  probing: boolean;
  idleMinutes: string;
  autoRestart: boolean;
  maxRestarts: string;
  requireApiKey: boolean;
  routerBridgeStatus: LocalRouterBridgeStatus | null;
  routerBridgeBusy: boolean;
  ollamaInfo: OllamaDiscoveryInfo | null;
  ollamaPort: string;
  ollamaModel: string;
  refreshingOllama: boolean;
  snapshot: EngineRuntimeSnapshot | null;
  logs: LogEntry[];
  logFilePath: string;
  busyAction: boolean;
  engineError: string | null;
  hardware: HardwareState;
  hwProfileStatus: "idle" | "copied" | "failed";
  modelPath: string;
  ctxOption: string;
  kvType: KvCacheType;
  planner: PlannerState;
  modelScan: ModelScanResult | null;
  modelsScanning: boolean;
  modelsError: string | null;
  sizeRecommendation: ModelSizeRecommendation | null;
  paramCatalog: ParamCatalog | null;
  profilesResponse: ProfileCatalogResponse | null;
  activeProfileId: string;
  activeGoal: OptimizationGoal;
  draftConfig: EngineConfig;
  preview: CommandPreviewResponse | null;
  tunerSnapshot: TunerRuntimeSnapshot | null;
  telemetryPanelOpen: boolean;
  telemetrySnapshot: TelemetrySnapshot | null;
  telemetrySamples: TelemetrySample[];
  webPanelStatus: WebPanelStatusSnapshot | null;
  safety: SystemSafetySnapshot | null;
  onCopyHwProfile: () => void;
  onRefreshHardware: () => void;
  onModelPathChange: (nextPath: string) => void;
  onCtxOptionChange: (nextCtx: string) => void;
  onKvTypeChange: (nextKv: KvCacheType) => void;
  onBrowseModel: () => void;
  onPlannerSubmit: (e: React.FormEvent) => void;
  onAddModelFolder: () => Promise<void>;
  onRemoveModelFolder: (folder: string) => Promise<void>;
  onRescanModels: () => Promise<void>;
  onSelectExploredModel: (path: string) => void;
  onOptimizeExploredModel: (path: string) => Promise<void>;
  onLaunchExploredModel: (path: string) => Promise<void>;
  onToggleTelemetry: () => void;
  onStartOptimize: (options: TunerStartOptions) => Promise<void>;
  onCancelOptimize: () => Promise<void>;
  onDiscardCheckpoint: () => Promise<void>;
  onClearBenchCache: () => Promise<void>;
  importedBenchSeed?: ImportedBenchReportPreview | null;
  onImportBenchSeed?: () => Promise<void>;
  onClearBenchSeed?: () => void;
  onShareBenchReport?: (goal: OptimizationGoal) => Promise<void>;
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
  onLaunch: (useDraftOverride: boolean) => Promise<void>;
  onStop: () => Promise<void>;
  onRestart: () => Promise<void>;
  onSelectEngine: (id: string) => Promise<void>;
  onClearCustomPath: () => Promise<void>;
  onBrowseBinary: () => Promise<void>;
  onAcceptEngine: (id: string) => Promise<void>;
  onProbe: () => Promise<void>;
  onCheckReleases: () => Promise<ReleaseCatalog | null>;
  onDownloadRelease: (
    catalog: ReleaseCatalog,
    assetName: string,
  ) => Promise<InstalledEngineEntry | null>;
  onIdleMinutesChange: (val: string) => void;
  onAutoRestartChange: (val: boolean) => void;
  onMaxRestartsChange: (val: string) => void;
  onRequireApiKeyChange: (next: boolean) => Promise<void>;
  onCopyApiKey: () => Promise<boolean>;
  onToggleRouterBridge: (enabled: boolean) => Promise<void>;
  onRefreshLogs: () => Promise<void>;
  onClearLogs: () => Promise<void>;
  onEngineKindChange: (kind: EngineKind) => Promise<void>;
  onOllamaPortChange: (port: string) => void;
  onOllamaModelChange: (model: string) => void;
  onRefreshOllama: () => Promise<void>;
  onBrowseOllamaBinary: () => Promise<void>;
  onClearOllamaBinary: () => Promise<void>;
  onConfigureWebPanel: (
    enabled: boolean,
    port: number | null,
  ) => Promise<WebPanelStatusSnapshot | null>;
  onGenerateWebPanelLink: () => Promise<WebPanelStatusSnapshot | null>;
  onRotateWebPanelToken: () => Promise<WebPanelStatusSnapshot | null>;
  onRefreshWebPanel: () => Promise<void>;
  onSafetyChange: (snap: SystemSafetySnapshot) => void;
  onRefreshSafety: () => Promise<void>;
}

export function AdvancedModeView(props: AdvancedModeViewProps) {
  const { t } = useTranslation();

  return (
    <>
      <nav className="quick-jump-nav" aria-label={t("nav.quickJumpLabel")}>
        {props.engineKind !== "ollama" && (
          <a className="quick-jump-link" href="#models-explorer-heading">
            <FolderSearch size={13} aria-hidden="true" />
            {t("nav.models")}
          </a>
        )}
        <a className="quick-jump-link" href="#telemetry-heading">
          <Activity size={13} aria-hidden="true" />
          {t("nav.telemetry")}
        </a>
        <a className="quick-jump-link" href="#hardware-heading">
          <Cpu size={13} aria-hidden="true" />
          {t("nav.hardware")}
        </a>
        <a className="quick-jump-link" href="#planner-heading">
          <HardDrive size={13} aria-hidden="true" />
          {t("nav.planner")}
        </a>
        {props.engineKind !== "ollama" && (
          <a className="quick-jump-link" href="#tuner-heading">
            <Sparkles size={13} aria-hidden="true" />
            {t("nav.tuner")}
          </a>
        )}
        <a className="quick-jump-link" href="#advanced-params-heading">
          <SlidersHorizontal size={13} aria-hidden="true" />
          {t("nav.params")}
        </a>
        <a className="quick-jump-link" href="#engine-heading">
          <Terminal size={13} aria-hidden="true" />
          {t("nav.engine")}
        </a>
        <a className="quick-jump-link" href="#web-panel-settings-heading">
          <Globe size={13} aria-hidden="true" />
          {t("nav.webPanel")}
        </a>
        <a className="quick-jump-link" href="#safety-heading">
          <ShieldCheck size={13} aria-hidden="true" />
          {t("nav.safety")}
        </a>
      </nav>

      {props.engineKind === "ollama" ? (
        <section className="card" role="note">
          <h2 className="card-title">{t("ollama.advancedGgufToolsHeading")}</h2>
          <p className="card-muted">{t("ollama.advancedGgufToolsNotice")}</p>
        </section>
      ) : (
        <ModelExplorerPanel
          scanResult={props.modelScan}
          scanning={props.modelsScanning}
          errorMsg={props.modelsError}
          selectedModelPath={props.modelPath}
          busyAction={props.busyAction}
          tunerRunning={props.tunerSnapshot?.state === "running"}
          sizeRecommendation={props.sizeRecommendation}
          onAddFolder={props.onAddModelFolder}
          onRemoveFolder={props.onRemoveModelFolder}
          onRescan={props.onRescanModels}
          onSelectModel={props.onSelectExploredModel}
          onOptimizeModel={props.onOptimizeExploredModel}
          onLaunchModel={props.onLaunchExploredModel}
        />
      )}

      <TelemetryPanel
        visible={props.telemetryPanelOpen}
        onToggleVisible={props.onToggleTelemetry}
        engineActive={props.engineActive}
        snapshot={props.telemetrySnapshot}
        samples={props.telemetrySamples}
      />

      <section className="card" aria-labelledby="status-heading">
        <div className="card-header-row">
          <div className="card-title-row">
            <span className="section-icon-box" aria-hidden="true">
              <Info size={16} />
            </span>
            <h2 id="status-heading" className="card-title">
              {t("status.heading")}
            </h2>
          </div>
        </div>
        <div className="card-body">
          <dl className="status-grid">
            <div className="status-item">
              <dt>{t("status.version")}</dt>
              <dd className="mono-text">{props.appInfo.version}</dd>
            </div>
            <div className="status-item">
              <dt>{t("status.platform")}</dt>
              <dd className="status-platform">
                <span>{props.appInfo.platform}</span>
                <span
                  className={
                    props.appInfo.platform_supported
                      ? "badge badge-ok"
                      : "badge badge-warn"
                  }
                >
                  {props.appInfo.platform_supported ? (
                    <CheckCircle2 size={12} aria-hidden="true" />
                  ) : (
                    <AlertTriangle size={12} aria-hidden="true" />
                  )}
                  {props.appInfo.platform_supported
                    ? t("status.supported")
                    : t("status.unsupported")}
                </span>
              </dd>
            </div>
          </dl>
        </div>
      </section>

      <HardwareCard
        hardware={props.hardware}
        hwProfileStatus={props.hwProfileStatus}
        onCopyHwProfile={props.onCopyHwProfile}
        onRefreshHardware={props.onRefreshHardware}
      />

      <PlannerCard
        modelPath={props.modelPath}
        ctxOption={props.ctxOption}
        kvType={props.kvType}
        planner={props.planner}
        onModelPathChange={props.onModelPathChange}
        onCtxOptionChange={props.onCtxOptionChange}
        onKvTypeChange={props.onKvTypeChange}
        onBrowseModel={props.onBrowseModel}
        onSubmit={props.onPlannerSubmit}
      />

      {props.engineKind !== "ollama" && (
        <TunerPanel
          modelPath={props.modelPath}
          hasAcceptedEngine={Boolean(props.selectedEngine?.accepted)}
          goal={props.activeGoal}
          snapshot={props.tunerSnapshot}
          onStartOptimize={props.onStartOptimize}
          onCancelOptimize={props.onCancelOptimize}
          onDiscardCheckpoint={props.onDiscardCheckpoint}
          onClearCache={props.onClearBenchCache}
          onSelectProfile={props.onSelectProfile}
          importedBenchSeed={props.importedBenchSeed}
          onImportBenchSeed={props.onImportBenchSeed}
          onClearBenchSeed={props.onClearBenchSeed}
          onShareBenchReport={props.onShareBenchReport}
        />
      )}

      <AdvancedParamsPanel
        lang={props.currentLang}
        catalog={props.paramCatalog}
        profilesResponse={props.profilesResponse}
        activeProfileId={props.activeProfileId}
        draftConfig={props.draftConfig}
        supportedFlags={
          props.probe?.supported_flags ??
          props.profilesResponse?.supported_flags ??
          null
        }
        preview={props.preview}
        snapshot={props.snapshot}
        busyAction={props.busyAction}
        hasAcceptedEngine={
          props.engineKind === "ollama"
            ? Boolean(props.ollamaInfo?.installed)
            : Boolean(props.selectedEngine?.accepted)
        }
        modelPath={props.modelPath}
        engineKind={props.engineKind}
        onDraftChange={props.onDraftChange}
        onSelectProfile={props.onSelectProfile}
        onResetToProfile={props.onResetToProfile}
        onSaveCustomProfile={props.onSaveCustomProfile}
        onDeleteCustomProfile={props.onDeleteCustomProfile}
        onExportProfile={props.onExportProfile}
        onImportProfile={props.onImportProfile}
        onLaunch={() => props.onLaunch(true)}
        onStop={props.onStop}
        onRestart={props.onRestart}
      />

      <EnginePanel
        engines={props.engines}
        selectedEngine={props.selectedEngine}
        customPathInput={props.customPathInput}
        onSelectEngine={props.onSelectEngine}
        onClearCustomPath={props.onClearCustomPath}
        onBrowseBinary={props.onBrowseBinary}
        onAcceptEngine={props.onAcceptEngine}
        probe={props.probe}
        probing={props.probing}
        onProbe={props.onProbe}
        onCheckReleases={props.onCheckReleases}
        onDownloadRelease={props.onDownloadRelease}
        idleMinutes={props.idleMinutes}
        onIdleMinutesChange={props.onIdleMinutesChange}
        autoRestart={props.autoRestart}
        onAutoRestartChange={props.onAutoRestartChange}
        maxRestarts={props.maxRestarts}
        onMaxRestartsChange={props.onMaxRestartsChange}
        requireApiKey={props.requireApiKey}
        onRequireApiKeyChange={props.onRequireApiKeyChange}
        onCopyApiKey={props.onCopyApiKey}
        routerBridgeStatus={props.routerBridgeStatus}
        routerBridgeBusy={props.routerBridgeBusy}
        onToggleRouterBridge={props.onToggleRouterBridge}
        snapshot={props.snapshot}
        logs={props.logs}
        logFilePath={props.logFilePath}
        onRefreshLogs={props.onRefreshLogs}
        onClearLogs={props.onClearLogs}
        errorMsg={props.engineError}
        engineKind={props.engineKind}
        onEngineKindChange={props.onEngineKindChange}
        ollamaInfo={props.ollamaInfo}
        ollamaPort={props.ollamaPort}
        onOllamaPortChange={props.onOllamaPortChange}
        ollamaModel={props.ollamaModel}
        onOllamaModelChange={props.onOllamaModelChange}
        refreshingOllama={props.refreshingOllama}
        onRefreshOllama={props.onRefreshOllama}
        onBrowseOllamaBinary={props.onBrowseOllamaBinary}
        onClearOllamaBinary={props.onClearOllamaBinary}
      />

      <WebPanelSettingsPanel
        status={props.webPanelStatus}
        onConfigure={props.onConfigureWebPanel}
        onGenerateLink={props.onGenerateWebPanelLink}
        onRotateToken={props.onRotateWebPanelToken}
        onRefresh={props.onRefreshWebPanel}
      />

      <SystemSafetyPanel
        safety={props.safety}
        engineActive={props.engineActive}
        onSafetyChange={props.onSafetyChange}
        onRefresh={props.onRefreshSafety}
        onUpdateSettings={(sw, bat, prio, dry) =>
          props.desktop.updateSystemSafetySettings(sw, bat, prio, dry)
        }
        onClearDryRunLog={() => props.desktop.clearDryRunLog()}
      />
    </>
  );
}
