import type {
  CommandPreviewResponse,
  DiscoveredEngine,
  EngineKind,
  EngineRuntimeSnapshot,
  EngineStatus,
  ImportedBenchReportPreview,
  InstalledEngineEntry,
  LocalRouterBridgeStatus,
  LogEntry,
  ModelScanResult,
  ModelSizeRecommendation,
  OllamaDiscoveryInfo,
  OptimizationGoal,
  PlanModelResponse,
  ProfileCatalogResponse,
  ReleaseCatalog,
  TunerRuntimeSnapshot,
  TunerStartOptions,
} from "../types/speedia";
import { EngineReadinessBar } from "./simple/EngineReadinessBar";
import { LaunchStep } from "./simple/LaunchStep";
import { ModelStep } from "./simple/ModelStep";
import { ProfileStep } from "./simple/ProfileStep";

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
  importedBenchSeed?: ImportedBenchReportPreview | null;
  onImportBenchSeed?: () => Promise<void>;
  onClearBenchSeed?: () => void;
  onShareBenchReport?: (goal: OptimizationGoal) => Promise<void>;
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
  routerBridgeStatus?: LocalRouterBridgeStatus | null;
  routerBridgeBusy?: boolean;
  onToggleRouterBridge?: (enabled: boolean) => Promise<void>;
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
  importedBenchSeed,
  onImportBenchSeed,
  onClearBenchSeed,
  onShareBenchReport,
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
  routerBridgeStatus = null,
  routerBridgeBusy = false,
  onToggleRouterBridge,
}: SimpleModePanelProps) {
  const isOllama = engineKind === "ollama";
  const ollamaReady = Boolean(ollamaInfo?.installed);
  const currentStatus: EngineStatus = snapshot?.status ?? { state: "stopped" };
  const isActive =
    currentStatus.state === "running" ||
    currentStatus.state === "starting" ||
    currentStatus.state === "unhealthy";

  return (
    <div className="stack-md">
      <EngineReadinessBar
        isOllama={isOllama}
        isActive={isActive}
        busyAction={busyAction}
        ollamaReady={ollamaReady}
        ollamaInfo={ollamaInfo}
        ollamaPort={ollamaPort}
        refreshingOllama={refreshingOllama}
        selectedEngine={selectedEngine}
        onEngineKindChange={onEngineKindChange}
        onBrowseOllamaBinary={onBrowseOllamaBinary}
        onRefreshOllama={onRefreshOllama}
        onAcceptEngine={onAcceptEngine}
        onBrowseEngineBinary={onBrowseEngineBinary}
        onCheckReleases={onCheckReleases}
        onDownloadRelease={onDownloadRelease}
        routerBridgeStatus={routerBridgeStatus}
        routerBridgeBusy={routerBridgeBusy}
        onToggleRouterBridge={onToggleRouterBridge}
      />

      <ModelStep
        isOllama={isOllama}
        ollamaInfo={ollamaInfo}
        ollamaPort={ollamaPort}
        onOllamaPortChange={onOllamaPortChange}
        ollamaModel={ollamaModel}
        onOllamaModelChange={onOllamaModelChange}
        sizeRecommendation={sizeRecommendation}
        modelPath={modelPath}
        onModelPathChange={onModelPathChange}
        onBrowseModel={onBrowseModel}
        onAnalyzeModel={onAnalyzeModel}
        plannerLoading={plannerLoading}
        plannerError={plannerError}
        plannerResult={plannerResult}
        modelExplorer={modelExplorer}
        busyAction={busyAction}
        tunerSnapshot={tunerSnapshot}
      />

      <ProfileStep
        isOllama={isOllama}
        profilesResponse={profilesResponse}
        activeProfileId={activeProfileId}
        onSelectProfile={onSelectProfile}
        onSwitchToAdvanced={onSwitchToAdvanced}
        modelPath={modelPath}
        selectedEngine={selectedEngine}
        tunerSnapshot={tunerSnapshot}
        onStartOptimize={onStartOptimize}
        onCancelOptimize={onCancelOptimize}
        onDiscardCheckpoint={onDiscardCheckpoint}
        onClearBenchCache={onClearBenchCache}
        importedBenchSeed={importedBenchSeed}
        onImportBenchSeed={onImportBenchSeed}
        onClearBenchSeed={onClearBenchSeed}
        onShareBenchReport={onShareBenchReport}
      />

      <LaunchStep
        isOllama={isOllama}
        isActive={isActive}
        ollamaReady={ollamaReady}
        engineKind={engineKind}
        selectedEngine={selectedEngine}
        modelPath={modelPath}
        currentStatus={currentStatus}
        snapshot={snapshot}
        preview={preview}
        logs={logs}
        onClearLogs={onClearLogs}
        onLaunch={onLaunch}
        onStop={onStop}
        onRestart={onRestart}
        busyAction={busyAction}
        errorMsg={errorMsg}
        webPanelRunning={webPanelRunning}
        onOpenWebPanelChat={onOpenWebPanelChat}
        onCopyApiKey={onCopyApiKey}
      />
    </div>
  );
}
