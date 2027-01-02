import { Sparkles, Terminal } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import "./App.css";
import {
  detectSpeediaTransport,
  type DesktopTransport,
  type WebPanelTransport,
  type WebSessionResponse,
} from "./api";
import { AdvancedModeView } from "./components/AdvancedModeView";
import { AppFooter } from "./components/AppFooter";
import { AppHeader, type AppMode } from "./components/AppHeader";
import { FirstRunWizard } from "./components/FirstRunWizard";
import { SimpleModePanel } from "./components/SimpleModePanel";
import { StatusBanners } from "./components/StatusBanners";
import { TelemetryPanel } from "./components/TelemetryPanel";
import { AdvancedModeDialog } from "./components/ui/AdvancedModeDialog";
import { OrbiMascot } from "./components/ui/OrbiMascot";
import { ShareBenchReportDialog } from "./components/ui/ShareBenchReportDialog";
import { Spinner } from "./components/ui/spinner";
import { WebPanelSettingsPanel } from "./components/WebPanelSettingsPanel";
import { WebPanelView } from "./components/WebPanelView";
import { useDesktopEvents } from "./hooks/useDesktopEvents";
import { useEngineState } from "./hooks/useEngineState";
import { useHardwareAndPlanner } from "./hooks/useHardwareAndPlanner";
import { useModelsExplorer } from "./hooks/useModelsExplorer";
import {
  EMPTY_CONFIG,
  useProfilesAndTuner,
} from "./hooks/useProfilesAndTuner";
import { useSafetyAndWebPanel } from "./hooks/useSafetyAndWebPanel";
import { type SupportedLanguage } from "./i18n";
import type {
  AppInfo,
  EngineConfig,
  ProfileCatalogResponse,
} from "./types/speedia";
import { getActiveModifiedPowerPlan } from "./utils/safety";

type BackendState =
  | { kind: "loading" }
  | { kind: "ready"; info: AppInfo; desktop: DesktopTransport }
  | { kind: "web"; web: WebPanelTransport; session: WebSessionResponse }
  | { kind: "web_unauthenticated"; status: number }
  | { kind: "preview" };

function App() {
  const { t, i18n } = useTranslation();
  const [mode, setMode] = useState<AppMode>("simple");
  const [backend, setBackend] = useState<BackendState>({ kind: "loading" });
  const [modelPath, setModelPath] = useState("");
  const [advancedWarningOpen, setAdvancedWarningOpen] = useState(false);

  const backgroundShellRef = useRef<HTMLDivElement | null>(null);
  const desktopRef = useRef<DesktopTransport | null>(null);
  if (backend.kind === "ready") {
    desktopRef.current = backend.desktop;
  }
  const activeDesktop = backend.kind === "ready" ? backend.desktop : null;
  const backendReady = backend.kind === "ready";

  const wizardAutoCheckedRef = useRef(false);
  const modelPathRef = useRef(modelPath);
  modelPathRef.current = modelPath;

  const setEngineErrorRef = useRef<(msg: string | null) => void>(() => {});
  const setEngineErrorProxy = useCallback((msg: string | null) => {
    setEngineErrorRef.current(msg);
  }, []);

  const loadHardwareRef = useRef<() => Promise<void>>(async () => {});
  const loadProfilesRef = useRef<
    (targetModelPath: string, forceSyncDraft?: boolean) => Promise<void>
  >(async () => {});
  const loadModelsRef = useRef<(forceScan?: boolean) => Promise<unknown>>(
    async () => null,
  );
  const setDraftDirtyRef = useRef<(dirty: boolean) => void>(() => {});
  const setDraftDirtyProxy = useCallback((dirty: boolean) => {
    setDraftDirtyRef.current(dirty);
  }, []);
  const profilesResponseRef = useRef<ProfileCatalogResponse | null>(null);
  const activeProfileIdRef = useRef("builtin:fast");
  const draftConfigRef = useRef<EngineConfig>(EMPTY_CONFIG);

  const safetyPanel = useSafetyAndWebPanel({
    desktopRef,
    setEngineError: setEngineErrorProxy,
  });

  const engine = useEngineState({
    desktopRef,
    modelPath,
    modelPathRef,
    setModelPath,
    safety: safetyPanel.safety,
    loadSafety: safetyPanel.loadSafety,
    loadHardwareRef,
    loadProfilesRef,
    profilesResponseRef,
    activeProfileIdRef,
    draftConfigRef,
  });
  setEngineErrorRef.current = engine.setEngineError;

  const hwPlanner = useHardwareAndPlanner({
    backendReady,
    desktopRef,
    modelPath,
    setModelPath,
    setDraftDirty: setDraftDirtyProxy,
    refreshEnginesIfMissing: engine.refreshEnginesIfMissing,
  });
  loadHardwareRef.current = hwPlanner.loadHardware;

  const profilesTuner = useProfilesAndTuner({
    backendReady,
    desktopRef,
    modelPath,
    engineKind: engine.engineKind,
    ollamaPort: engine.ollamaPort,
    ollamaModel: engine.ollamaModel,
    idleMinutes: engine.idleMinutes,
    selectedEngine: engine.selectedEngine,
    setHardware: hwPlanner.setHardware,
    setEngineError: engine.setEngineError,
    loadModelsRef,
  });
  loadProfilesRef.current = profilesTuner.loadProfiles;
  setDraftDirtyRef.current = profilesTuner.setDraftDirty;
  profilesResponseRef.current = profilesTuner.profilesResponse;
  activeProfileIdRef.current = profilesTuner.activeProfileId;
  draftConfigRef.current = profilesTuner.draftConfig;

  const models = useModelsExplorer({
    desktopRef,
    setModelPath,
    setDraftDirty: profilesTuner.setDraftDirty,
    setEngineError: engine.setEngineError,
    setTunerSnapshot: profilesTuner.setTunerSnapshot,
    setBusyAction: engine.setBusyAction,
    setSnapshot: engine.setSnapshot,
    loadSafety: safetyPanel.loadSafety,
    activeGoal: profilesTuner.activeGoal,
    activeProfileId: profilesTuner.activeProfileId,
    buildLifecycleOptions: engine.buildLifecycleOptions,
  });
  loadModelsRef.current = models.loadModels;

  const events = useDesktopEvents({
    desktop: activeDesktop,
    modelPathRef,
    refreshEnginesIfMissing: engine.refreshEnginesIfMissing,
    setSafety: safetyPanel.setSafety,
    setTrayStartNote: safetyPanel.setTrayStartNote,
    setSnapshot: engine.setSnapshot,
    setLogs: engine.setLogs,
    setActiveProfileId: profilesTuner.setActiveProfileId,
    setDraftDirty: profilesTuner.setDraftDirty,
    setTunerSnapshot: profilesTuner.setTunerSnapshot,
    setQuarantineNotices: safetyPanel.setQuarantineNotices,
    loadProfiles: profilesTuner.loadProfiles,
    loadModels: models.loadModels,
  });

  const handleRequestModeChange = useCallback(
    (nextMode: AppMode) => {
      if (nextMode === "advanced") {
        if (mode !== "advanced") {
          setAdvancedWarningOpen(true);
        }
        return;
      }
      setMode("simple");
    },
    [mode],
  );

  const handleConfirmAdvancedMode = useCallback(() => {
    setAdvancedWarningOpen(false);
    setMode("advanced");
  }, []);

  const handleCancelAdvancedMode = useCallback(() => {
    setAdvancedWarningOpen(false);
  }, []);

  useEffect(() => {
    if (backgroundShellRef.current) {
      backgroundShellRef.current.inert =
        safetyPanel.wizardOpen || profilesTuner.shareReportOpen;
    }
  }, [safetyPanel.wizardOpen, profilesTuner.shareReportOpen]);

  const currentLang: SupportedLanguage =
    i18n.resolvedLanguage === "es" ? "es" : "en";

  useEffect(() => {
    document.documentElement.lang = currentLang;
    document.title = `${t("app.title")} ${t("brand.desktopTag")} — ${t("app.subtitle")}`;
  }, [currentLang, t]);

  useEffect(() => {
    let cancelled = false;

    void detectSpeediaTransport().then(async (detected) => {
      if (cancelled) return;
      if (detected.kind === "web") {
        setBackend({
          kind: "web",
          web: detected.web,
          session: detected.session,
        });
        return;
      }
      if (detected.kind === "web_unauthenticated") {
        setBackend({ kind: "web_unauthenticated", status: detected.status });
        return;
      }
      if (detected.kind === "preview") {
        setBackend({ kind: "preview" });
        hwPlanner.setHardware({ kind: "error", message: "" });
        return;
      }

      const { desktop, appInfo } = detected;
      desktopRef.current = desktop;
      setBackend({ kind: "ready", info: appInfo, desktop });

      void hwPlanner.loadHardware();
      void safetyPanel.loadSafety();
      void safetyPanel.loadWebPanelStatus();
      void desktop
        .getParamCatalog()
        .then((cat) => {
          if (!cancelled) profilesTuner.setParamCatalog(cat);
        })
        .catch(() => {});
      void desktop
        .getQuarantineNotices()
        .then((notices) => {
          if (!cancelled && notices.length > 0) {
            safetyPanel.setQuarantineNotices(notices);
          }
        })
        .catch(() => {});

      const [engList, scanRes, onboardingDone] = await Promise.all([
        engine.loadEnginesAndStatus(),
        models.loadModels(false),
        desktop.getOnboardingCompleted().catch(() => true),
      ]);
      if (!cancelled && !wizardAutoCheckedRef.current) {
        wizardAutoCheckedRef.current = true;
        const hasAccepted = Boolean(
          engList?.engines.some((eng) => eng.accepted),
        );
        const hasFolders = Boolean(scanRes && scanRes.folders.length > 0);
        if (!onboardingDone && (!hasAccepted || !hasFolders)) {
          safetyPanel.setWizardOpen(true);
        }
      }
    });

    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    if (backend.kind !== "ready") return;
    void backend.desktop.setUiLanguage(currentLang).catch(() => {});
  }, [backend, currentLang]);

  const handleLanguageChange = (lang: SupportedLanguage) => {
    void i18n.changeLanguage(lang);
    void desktopRef.current?.setUiLanguage(lang).catch(() => {});
  };

  const engineActive =
    engine.snapshot !== null &&
    (engine.snapshot.status.state === "starting" ||
      engine.snapshot.status.state === "running" ||
      engine.snapshot.status.state === "unhealthy");
  const activeEndpoint =
    engine.snapshot?.status.state === "running"
      ? engine.snapshot.status.endpoint
      : null;
  const modifiedPowerPlan = useMemo(
    () => getActiveModifiedPowerPlan(safetyPanel.safety),
    [safetyPanel.safety],
  );
  const directoryPermissionWarnings = useMemo(
    () =>
      (safetyPanel.safety?.runtime_warnings ?? []).filter(
        (w) => w.code === "directory_permissions_failed",
      ),
    [safetyPanel.safety],
  );

  if (backend.kind === "web") {
    return (
      <WebPanelView transport={backend.web} session={backend.session} />
    );
  }

  if (backend.kind === "web_unauthenticated") {
    return (
      <div className="app-root">
        <a className="skip-link" href="#main-content">
          {t("a11y.skipToContent")}
        </a>
        <AppHeader
          variant="web_unauthenticated"
          currentLang={currentLang}
          onLanguageChange={(lang) => void i18n.changeLanguage(lang)}
        />
        <main id="main-content" className="app-shell">
          <section className="card" role="alert">
            <div className="card-body empty-state">
              <OrbiMascot variant="error" size={84} />
              <h2 className="card-title">{t("webPanel.authRequiredTitle")}</h2>
              <p className="card-muted max-w-lg">
                {backend.status === 429
                  ? t("webPanel.rateLimitedMessage")
                  : t("webPanel.authRequiredMessage")}
              </p>
            </div>
          </section>
        </main>
      </div>
    );
  }

  return (
    <div className="app-root">
      <div
        ref={backgroundShellRef}
        className="app-background-shell"
        aria-hidden={
          safetyPanel.wizardOpen ||
          advancedWarningOpen ||
          profilesTuner.shareReportOpen ||
          undefined
        }
      >
        <a className="skip-link" href="#main-content">
          {t("a11y.skipToContent")}
        </a>

        <AppHeader
          currentLang={currentLang}
          onLanguageChange={handleLanguageChange}
          mode={mode}
          onModeChange={handleRequestModeChange}
          showWizardButton={backend.kind === "ready"}
          onOpenWizard={() => safetyPanel.setWizardOpen(true)}
          webPanelStatus={safetyPanel.webPanelStatus}
        />

        <main id="main-content" className="app-shell">
          <StatusBanners
            engineActive={engineActive}
            activeEndpoint={activeEndpoint}
            modifiedPowerPlan={modifiedPowerPlan}
            safety={safetyPanel.safety}
            trayStartNote={safetyPanel.trayStartNote}
            dirWarningsDismissed={safetyPanel.dirWarningsDismissed}
            directoryPermissionWarnings={directoryPermissionWarnings}
            quarantineNotices={safetyPanel.quarantineNotices}
            onStopEngine={() => void engine.handleStop()}
            onDismissRecovery={() => void safetyPanel.handleDismissRecovery()}
            onDismissTrayStartNote={() => safetyPanel.setTrayStartNote(false)}
            onDismissDirWarnings={() => safetyPanel.setDirWarningsDismissed(true)}
            onDismissQuarantine={() => void safetyPanel.handleDismissQuarantine()}
          />

          {backend.kind === "loading" && (
            <section className="card">
              <div className="card-body flex items-center gap-4">
                <OrbiMascot variant="thinking" size={56} />
                <p className="card-muted inline-flex items-center gap-2">
                  <Spinner size={16} />
                  {t("status.loading")}
                </p>
              </div>
            </section>
          )}

          {backend.kind === "preview" && (
            <section className="card">
              <div className="card-body flex items-center gap-4">
                <OrbiMascot variant="desktop" size={56} />
                <p className="card-muted">{t("status.previewOnly")}</p>
              </div>
            </section>
          )}

          {backend.kind === "ready" && mode === "simple" && (
            <>
              <section className="card">
                <div className="card-body mode-hero">
                  <div className="mode-hero-main">
                    <OrbiMascot
                      variant={
                        profilesTuner.tunerSnapshot?.state === "running"
                          ? "bench"
                          : engineActive
                            ? "happy"
                            : "desktop"
                      }
                      size={64}
                    />
                    <div className="min-w-0">
                      <span className="eyebrow-pill">
                        <Sparkles size={11} aria-hidden="true" />
                        {t("brand.heroEyebrow")}
                      </span>
                      <h2 className="mode-hero-title">{t("brand.heroTitle")}</h2>
                      <p className="mode-hero-desc">
                        {t("brand.heroDescription")}
                      </p>
                    </div>
                  </div>
                  <div className="badge-row">
                    <span className="badge badge-info">
                      <Terminal size={12} aria-hidden="true" />
                      {engine.engineKind === "ollama"
                        ? t("engine.backendOllama")
                        : t("engine.backendLlamaCpp")}
                    </span>
                    <span className="badge badge-neutral font-mono">
                      {t("brand.versionTag", { version: backend.info.version })}
                    </span>
                  </div>
                </div>
              </section>

              <SimpleModePanel
                modelPath={modelPath}
                onModelPathChange={(nextPath) => {
                  setModelPath(nextPath);
                  profilesTuner.setDraftDirty(false);
                }}
                onBrowseModel={hwPlanner.handleBrowseModel}
                onAnalyzeModel={() =>
                  hwPlanner.runPlan(
                    modelPath,
                    hwPlanner.ctxOption,
                    hwPlanner.kvType,
                  )
                }
                plannerLoading={hwPlanner.planner.kind === "loading"}
                plannerError={
                  hwPlanner.planner.kind === "error"
                    ? hwPlanner.planner.message
                    : null
                }
                plannerResult={
                  hwPlanner.planner.kind === "ready"
                    ? hwPlanner.planner.data
                    : null
                }
                selectedEngine={engine.selectedEngine}
                onAcceptEngine={engine.handleAcceptEngine}
                onBrowseEngineBinary={engine.handleBrowseBinary}
                onCheckReleases={engine.handleCheckReleases}
                onDownloadRelease={engine.handleDownloadRelease}
                profilesResponse={profilesTuner.profilesResponse}
                activeProfileId={profilesTuner.activeProfileId}
                onSelectProfile={profilesTuner.handleSelectProfile}
                preview={profilesTuner.preview}
                snapshot={engine.snapshot}
                logs={engine.logs}
                onClearLogs={engine.handleClearLogs}
                onLaunch={() => engine.handleLaunch(false)}
                onStop={engine.handleStop}
                onRestart={engine.handleRestart}
                busyAction={engine.busyAction}
                errorMsg={engine.engineError}
                onSwitchToAdvanced={() => handleRequestModeChange("advanced")}
                tunerSnapshot={profilesTuner.tunerSnapshot}
                onStartOptimize={profilesTuner.handleStartOptimize}
                onCancelOptimize={profilesTuner.handleCancelOptimize}
                onDiscardCheckpoint={profilesTuner.handleDiscardCheckpoint}
                onClearBenchCache={profilesTuner.handleClearBenchCache}
                importedBenchSeed={profilesTuner.importedBenchSeed}
                onImportBenchSeed={profilesTuner.handleImportBenchSeed}
                onClearBenchSeed={profilesTuner.handleClearBenchSeed}
                onShareBenchReport={profilesTuner.handleOpenShareBenchReport}
                modelExplorer={{
                  scanResult: models.modelScan,
                  scanning: models.modelsScanning,
                  errorMsg: models.modelsError,
                  onAddFolder: models.handleAddModelFolder,
                  onRemoveFolder: models.handleRemoveModelFolder,
                  onRescan: async () => {
                    await models.loadModels(true);
                  },
                  onSelectModel: models.handleSelectExploredModel,
                  onOptimizeModel: models.handleOptimizeExploredModel,
                  onLaunchModel: models.handleLaunchExploredModel,
                }}
                engineKind={engine.engineKind}
                onEngineKindChange={engine.handleEngineKindChange}
                ollamaInfo={engine.ollamaInfo}
                ollamaPort={engine.ollamaPort}
                onOllamaPortChange={engine.setOllamaPort}
                ollamaModel={engine.ollamaModel}
                onOllamaModelChange={engine.setOllamaModel}
                refreshingOllama={engine.refreshingOllama}
                onRefreshOllama={engine.handleRefreshOllama}
                onBrowseOllamaBinary={engine.handleBrowseOllamaBinary}
                sizeRecommendation={hwPlanner.sizeRecommendation}
                webPanelRunning={Boolean(safetyPanel.webPanelStatus?.running)}
                onOpenWebPanelChat={safetyPanel.handleOpenWebPanelChat}
                onCopyApiKey={engine.handleCopyApiKey}
                routerBridgeStatus={engine.routerBridgeStatus}
                routerBridgeBusy={engine.routerBridgeBusy}
                onToggleRouterBridge={engine.handleToggleRouterBridge}
              />

              <TelemetryPanel
                visible={events.telemetryPanelOpen}
                onToggleVisible={() =>
                  events.setTelemetryPanelOpen((prev) => !prev)
                }
                engineActive={engineActive}
                snapshot={events.telemetrySnapshot}
                samples={events.telemetrySamples}
              />

              <WebPanelSettingsPanel
                status={safetyPanel.webPanelStatus}
                onConfigure={safetyPanel.handleConfigureWebPanel}
                onGenerateLink={safetyPanel.handleGenerateWebPanelLink}
                onRotateToken={safetyPanel.handleRotateWebPanelToken}
                onRefresh={safetyPanel.loadWebPanelStatus}
              />
            </>
          )}

          {backend.kind === "ready" && mode === "advanced" && (
            <AdvancedModeView
              appInfo={backend.info}
              desktop={backend.desktop}
              currentLang={currentLang}
              engineKind={engine.engineKind}
              engineActive={engineActive}
              engines={engine.engines}
              selectedEngine={engine.selectedEngine}
              customPathInput={engine.customPathInput}
              probe={engine.probe}
              probing={engine.probing}
              idleMinutes={engine.idleMinutes}
              autoRestart={engine.autoRestart}
              maxRestarts={engine.maxRestarts}
              requireApiKey={engine.requireApiKey}
              routerBridgeStatus={engine.routerBridgeStatus}
              routerBridgeBusy={engine.routerBridgeBusy}
              ollamaInfo={engine.ollamaInfo}
              ollamaPort={engine.ollamaPort}
              ollamaModel={engine.ollamaModel}
              refreshingOllama={engine.refreshingOllama}
              snapshot={engine.snapshot}
              logs={engine.logs}
              logFilePath={engine.logFilePath}
              busyAction={engine.busyAction}
              engineError={engine.engineError}
              hardware={hwPlanner.hardware}
              hwProfileStatus={hwPlanner.hwProfileStatus}
              modelPath={modelPath}
              ctxOption={hwPlanner.ctxOption}
              kvType={hwPlanner.kvType}
              planner={hwPlanner.planner}
              modelScan={models.modelScan}
              modelsScanning={models.modelsScanning}
              modelsError={models.modelsError}
              sizeRecommendation={hwPlanner.sizeRecommendation}
              paramCatalog={profilesTuner.paramCatalog}
              profilesResponse={profilesTuner.profilesResponse}
              activeProfileId={profilesTuner.activeProfileId}
              activeGoal={profilesTuner.activeGoal}
              draftConfig={profilesTuner.draftConfig}
              preview={profilesTuner.preview}
              tunerSnapshot={profilesTuner.tunerSnapshot}
              telemetryPanelOpen={events.telemetryPanelOpen}
              telemetrySnapshot={events.telemetrySnapshot}
              telemetrySamples={events.telemetrySamples}
              webPanelStatus={safetyPanel.webPanelStatus}
              safety={safetyPanel.safety}
              onCopyHwProfile={() => void hwPlanner.handleCopyHwProfile()}
              onRefreshHardware={() => void hwPlanner.loadHardware()}
              onModelPathChange={(nextPath) => {
                setModelPath(nextPath);
                profilesTuner.setDraftDirty(false);
              }}
              onCtxOptionChange={hwPlanner.setCtxOption}
              onKvTypeChange={hwPlanner.setKvType}
              onBrowseModel={() => void hwPlanner.handleBrowseModel()}
              onPlannerSubmit={hwPlanner.handleFormSubmit}
              onAddModelFolder={models.handleAddModelFolder}
              onRemoveModelFolder={models.handleRemoveModelFolder}
              onRescanModels={async () => {
                await models.loadModels(true);
              }}
              onSelectExploredModel={models.handleSelectExploredModel}
              onOptimizeExploredModel={models.handleOptimizeExploredModel}
              onLaunchExploredModel={models.handleLaunchExploredModel}
              onToggleTelemetry={() =>
                events.setTelemetryPanelOpen((prev) => !prev)
              }
              onStartOptimize={profilesTuner.handleStartOptimize}
              onCancelOptimize={profilesTuner.handleCancelOptimize}
              onDiscardCheckpoint={profilesTuner.handleDiscardCheckpoint}
              onClearBenchCache={profilesTuner.handleClearBenchCache}
              importedBenchSeed={profilesTuner.importedBenchSeed}
              onImportBenchSeed={profilesTuner.handleImportBenchSeed}
              onClearBenchSeed={profilesTuner.handleClearBenchSeed}
              onShareBenchReport={profilesTuner.handleOpenShareBenchReport}
              onDraftChange={(next) => {
                profilesTuner.setDraftConfig(next);
                profilesTuner.setDraftDirty(true);
              }}
              onSelectProfile={profilesTuner.handleSelectProfile}
              onResetToProfile={profilesTuner.handleResetToProfile}
              onSaveCustomProfile={profilesTuner.handleSaveCustomProfile}
              onDeleteCustomProfile={profilesTuner.handleDeleteCustomProfile}
              onExportProfile={profilesTuner.handleExportProfile}
              onImportProfile={profilesTuner.handleImportProfile}
              onLaunch={engine.handleLaunch}
              onStop={engine.handleStop}
              onRestart={engine.handleRestart}
              onSelectEngine={engine.handleSelectEngine}
              onClearCustomPath={engine.handleClearCustomPath}
              onBrowseBinary={engine.handleBrowseBinary}
              onAcceptEngine={engine.handleAcceptEngine}
              onProbe={engine.handleProbe}
              onCheckReleases={engine.handleCheckReleases}
              onDownloadRelease={engine.handleDownloadRelease}
              onIdleMinutesChange={engine.setIdleMinutes}
              onAutoRestartChange={engine.setAutoRestart}
              onMaxRestartsChange={engine.setMaxRestarts}
              onRequireApiKeyChange={engine.handleRequireApiKeyChange}
              onCopyApiKey={engine.handleCopyApiKey}
              onToggleRouterBridge={engine.handleToggleRouterBridge}
              onRefreshLogs={engine.handleRefreshLogs}
              onClearLogs={engine.handleClearLogs}
              onEngineKindChange={engine.handleEngineKindChange}
              onOllamaPortChange={engine.setOllamaPort}
              onOllamaModelChange={engine.setOllamaModel}
              onRefreshOllama={engine.handleRefreshOllama}
              onBrowseOllamaBinary={engine.handleBrowseOllamaBinary}
              onClearOllamaBinary={engine.handleClearOllamaBinary}
              onConfigureWebPanel={safetyPanel.handleConfigureWebPanel}
              onGenerateWebPanelLink={safetyPanel.handleGenerateWebPanelLink}
              onRotateWebPanelToken={safetyPanel.handleRotateWebPanelToken}
              onRefreshWebPanel={safetyPanel.loadWebPanelStatus}
              onSafetyChange={safetyPanel.setSafety}
              onRefreshSafety={safetyPanel.loadSafety}
            />
          )}
        </main>

        <AppFooter />
      </div>

      <AdvancedModeDialog
        open={advancedWarningOpen}
        onCancel={handleCancelAdvancedMode}
        onConfirm={handleConfirmAdvancedMode}
      />

      <ShareBenchReportDialog
        open={profilesTuner.shareReportOpen}
        loading={profilesTuner.shareReportLoading}
        data={profilesTuner.shareReportData}
        error={profilesTuner.shareReportError}
        savedPath={profilesTuner.shareReportSavedPath}
        onClose={profilesTuner.handleCloseShareBenchReport}
        onSaveFile={profilesTuner.handleSaveBenchReport}
      />

      {backend.kind === "ready" && (
        <FirstRunWizard
          open={safetyPanel.wizardOpen}
          hardware={
            hwPlanner.hardware.kind === "ready" ? hwPlanner.hardware.data : null
          }
          hardwareLoading={hwPlanner.hardware.kind === "loading"}
          onRefreshHardware={hwPlanner.loadHardware}
          selectedEngine={engine.selectedEngine}
          onCheckReleases={engine.handleCheckReleases}
          onDownloadRelease={engine.handleDownloadRelease}
          onAcceptEngine={engine.handleAcceptEngine}
          onBrowseEngineBinary={engine.handleBrowseBinary}
          modelScan={models.modelScan}
          modelsScanning={models.modelsScanning}
          onAddModelFolder={models.handleAddModelFolder}
          sizeRecommendation={hwPlanner.sizeRecommendation}
          errorMsg={engine.engineError ?? models.modelsError}
          onComplete={safetyPanel.handleCompleteWizard}
          onSkip={safetyPanel.handleCompleteWizard}
          engineKind={engine.engineKind}
          onEngineKindChange={engine.handleEngineKindChange}
          ollamaInfo={engine.ollamaInfo}
          refreshingOllama={engine.refreshingOllama}
          onRefreshOllama={engine.handleRefreshOllama}
          onBrowseOllamaBinary={engine.handleBrowseOllamaBinary}
          onCopyHwProfile={hwPlanner.handleCopyHwProfile}
          hwProfileStatus={hwPlanner.hwProfileStatus}
        />
      )}
    </div>
  );
}

export default App;
