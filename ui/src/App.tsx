import {
  Activity,
  AlertTriangle,
  Check,
  CheckCircle2,
  Compass,
  Copy,
  Cpu,
  FolderSearch,
  Globe,
  HardDrive,
  Info,
  RefreshCw,
  ShieldCheck,
  SlidersHorizontal,
  Sparkles,
  Square,
  Terminal,
  XCircle,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import "./App.css";
import {
  detectSpeediaTransport,
  type DesktopTransport,
  type WebPanelStatusSnapshot,
  type WebPanelTransport,
  type WebSessionResponse,
} from "./api";
import { AdvancedParamsPanel } from "./components/AdvancedParamsPanel";
import { DirectoryPermissionsBanner } from "./components/DirectoryPermissionsBanner";
import { EnginePanel } from "./components/EnginePanel";
import { FirstRunWizard } from "./components/FirstRunWizard";
import { ModelExplorerPanel } from "./components/ModelExplorerPanel";
import { SimpleModePanel } from "./components/SimpleModePanel";
import { SystemSafetyPanel } from "./components/SystemSafetyPanel";
import { TelemetryPanel } from "./components/TelemetryPanel";
import { TunerPanel } from "./components/TunerPanel";
import { AdvancedModeDialog } from "./components/ui/AdvancedModeDialog";
import { BrandLogo } from "./components/ui/BrandLogo";
import { HeaderMenu } from "./components/ui/HeaderMenu";
import { OrbiMascot } from "./components/ui/OrbiMascot";
import { Spinner } from "./components/ui/spinner";
import { WebPanelSettingsPanel } from "./components/WebPanelSettingsPanel";
import { WebPanelView } from "./components/WebPanelView";
import { type SupportedLanguage } from "./i18n";
import type {
  AppInfo,
  CommandPreviewResponse,
  Detected,
  DiscoveredEngine,
  EngineConfig,
  EngineKind,
  EngineProbeResult,
  EngineRuntimeSnapshot,
  FitStatus,
  HardwareFingerprint,
  InstalledEngineEntry,
  KvCacheType,
  LogEntry,
  ModelScanResult,
  ModelSizeRecommendation,
  OllamaDiscoveryInfo,
  OptimizationGoal,
  ParamCatalog,
  PlanModelResponse,
  ProfileCatalogResponse,
  ProfileChangedEvent,
  ReleaseCatalog,
  SystemSafetySnapshot,
  TelemetrySample,
  TelemetrySnapshot,
  TunerRuntimeSnapshot,
  TunerStartOptions,
} from "./types/speedia";
import {
  formatBytes,
  formatPercent,
  formatQuantization,
  formatTokens,
  sanitizeDisplayText,
} from "./utils/format";
import {
  formatGpuDetectionNote,
  formatPlanAlternativeLabel,
  formatPlanWarning,
  formatRestoredActionSummary,
  formatSafetyWarning,
  formatUserError,
} from "./utils/localize";
import { sanitizeConfigForOllamaLaunch } from "./utils/profiles";
import { getActiveModifiedPowerPlan } from "./utils/safety";
import { appendTelemetrySample } from "./utils/telemetry";

type AppMode = "simple" | "advanced";

type BackendState =
  | { kind: "loading" }
  | { kind: "ready"; info: AppInfo; desktop: DesktopTransport }
  | { kind: "web"; web: WebPanelTransport; session: WebSessionResponse }
  | { kind: "web_unauthenticated"; status: number }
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

const EMPTY_CONFIG: EngineConfig = {
  schema: "speedia.engine_config.v1",
  model_path: "",
  host: "127.0.0.1",
  port: 8080,
  threads: null,
  gpu_layers: null,
  ctx_size: 4096,
  batch_size: null,
  ubatch_size: null,
  flash_attn: "on",
  cache_type_k: null,
  cache_type_v: null,
  no_mmap: false,
  mlock: false,
  cpu_moe: false,
  n_cpu_moe: null,
  override_tensors: [],
};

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
  const [mode, setMode] = useState<AppMode>("simple");
  const [backend, setBackend] = useState<BackendState>({ kind: "loading" });
  const [hardware, setHardware] = useState<HardwareState>({ kind: "loading" });
  const [sizeRecommendation, setSizeRecommendation] =
    useState<ModelSizeRecommendation | null>(null);
  const [modelPath, setModelPath] = useState("");
  const [ctxOption, setCtxOption] = useState<string>("auto");
  const [kvType, setKvType] = useState<KvCacheType>("f16");
  const [planner, setPlanner] = useState<PlannerState>({ kind: "idle" });
  const [safety, setSafety] = useState<SystemSafetySnapshot | null>(null);
  const [trayStartNote, setTrayStartNote] = useState(false);
  const [quarantineNotices, setQuarantineNotices] = useState<string[]>([]);
  const [dirWarningsDismissed, setDirWarningsDismissed] = useState(false);

  const [engines, setEngines] = useState<DiscoveredEngine[]>([]);
  const [engineKind, setEngineKind] = useState<EngineKind>("llama_cpp");
  const [ollamaInfo, setOllamaInfo] = useState<OllamaDiscoveryInfo | null>(
    null,
  );
  const [ollamaPort, setOllamaPort] = useState("11434");
  const [ollamaModel, setOllamaModel] = useState("");
  const [refreshingOllama, setRefreshingOllama] = useState(false);
  const [selectedEngineId, setSelectedEngineId] = useState("");
  const [customPathInput, setCustomPathInput] = useState("");
  const [probe, setProbe] = useState<EngineProbeResult | null>(null);
  const [probing, setProbing] = useState(false);
  const [idleMinutes, setIdleMinutes] = useState("0");
  const [autoRestart, setAutoRestart] = useState(false);
  const [maxRestarts, setMaxRestarts] = useState("2");
  const [requireApiKey, setRequireApiKey] = useState(true);

  const [paramCatalog, setParamCatalog] = useState<ParamCatalog | null>(null);
  const [profilesResponse, setProfilesResponse] =
    useState<ProfileCatalogResponse | null>(null);
  const [activeProfileId, setActiveProfileId] = useState("builtin:fast");
  const [draftConfig, setDraftConfig] = useState<EngineConfig>(EMPTY_CONFIG);
  const [draftDirty, setDraftDirty] = useState(false);
  const [preview, setPreview] = useState<CommandPreviewResponse | null>(null);

  const [snapshot, setSnapshot] = useState<EngineRuntimeSnapshot | null>(null);
  const [logs, setLogs] = useState<LogEntry[]>([]);
  const [logFilePath, setLogFilePath] = useState("");
  const [busyAction, setBusyAction] = useState(false);
  const [engineError, setEngineError] = useState<string | null>(null);
  const [tunerSnapshot, setTunerSnapshot] =
    useState<TunerRuntimeSnapshot | null>(null);

  const [modelScan, setModelScan] = useState<ModelScanResult | null>(null);
  const [modelsScanning, setModelsScanning] = useState(false);
  const [modelsError, setModelsError] = useState<string | null>(null);

  const [telemetryPanelOpen, setTelemetryPanelOpen] = useState(false);
  const [documentHidden, setDocumentHidden] = useState(
    () => typeof document !== "undefined" && document.hidden,
  );
  const [telemetrySnapshot, setTelemetrySnapshot] =
    useState<TelemetrySnapshot | null>(null);
  const [telemetrySamples, setTelemetrySamples] = useState<TelemetrySample[]>(
    [],
  );

  const [webPanelStatus, setWebPanelStatus] =
    useState<WebPanelStatusSnapshot | null>(null);
  const [wizardOpen, setWizardOpen] = useState(false);
  const [advancedWarningOpen, setAdvancedWarningOpen] = useState(false);
  const [hwProfileStatus, setHwProfileStatus] = useState<
    "idle" | "copied" | "failed"
  >("idle");
  const hwProfileTimerRef = useRef<number | null>(null);
  const backgroundShellRef = useRef<HTMLDivElement | null>(null);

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
    return () => {
      if (hwProfileTimerRef.current !== null) {
        window.clearTimeout(hwProfileTimerRef.current);
      }
    };
  }, []);

  const handleCopyHwProfile = useCallback(async () => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    try {
      const exported = await desktop.exportHwProfileV1();
      await navigator.clipboard.writeText(exported.json);
      setHwProfileStatus("copied");
    } catch {
      setHwProfileStatus("failed");
    }
    if (hwProfileTimerRef.current !== null) {
      window.clearTimeout(hwProfileTimerRef.current);
    }
    hwProfileTimerRef.current = window.setTimeout(() => {
      setHwProfileStatus("idle");
      hwProfileTimerRef.current = null;
    }, 2600);
  }, []);

  useEffect(() => {
    if (backgroundShellRef.current) {
      backgroundShellRef.current.inert = wizardOpen;
    }
  }, [wizardOpen]);

  const desktopRef = useRef<DesktopTransport | null>(null);
  if (backend.kind === "ready") {
    desktopRef.current = backend.desktop;
  }

  const initialModelAppliedRef = useRef(false);
  const wizardAutoCheckedRef = useRef(false);
  const modelPathRef = useRef(modelPath);
  modelPathRef.current = modelPath;
  const draftDirtyRef = useRef(draftDirty);
  draftDirtyRef.current = draftDirty;
  const planSeqRef = useRef(0);
  const profilesSeqRef = useRef(0);
  const tunerSeqRef = useRef(0);
  const lastEngineRefreshRef = useRef(0);

  const currentLang: SupportedLanguage =
    i18n.resolvedLanguage === "es" ? "es" : "en";

  useEffect(() => {
    document.documentElement.lang = currentLang;
    document.title = `${t("app.title")} ${t("brand.desktopTag")} — ${t("app.subtitle")}`;
  }, [currentLang, t]);

  const selectedEngine = useMemo(
    () => engines.find((e) => e.id === selectedEngineId) ?? engines[0] ?? null,
    [engines, selectedEngineId],
  );

  const loadSafety = useCallback(async () => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    try {
      const snap = await desktop.getSystemSafetyStatus();
      setSafety(snap);
    } catch {
      // Ignore outside Tauri runtime.
    }
  }, []);

  const loadWebPanelStatus = useCallback(async () => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    try {
      const snap = await desktop.getWebPanelStatus();
      setWebPanelStatus(snap);
    } catch {
      // Ignore outside Tauri runtime.
    }
  }, []);

  const loadModels = useCallback(async (forceScan = false) => {
    const desktop = desktopRef.current;
    if (!desktop) return null;
    setModelsScanning(true);
    setModelsError(null);
    try {
      const res = forceScan
        ? await desktop.scanModels()
        : await desktop.listModels();
      setModelScan(res);
      return res;
    } catch (err) {
      setModelsError(err instanceof Error ? err.message : String(err));
      return null;
    } finally {
      setModelsScanning(false);
    }
  }, []);

  const loadHardware = useCallback(async () => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    setHardware({ kind: "loading" });
    try {
      const data = await desktop.detectHardware();
      setHardware({ kind: "ready", data });
      try {
        const rec = await desktop.getModelSizeRecommendation();
        setSizeRecommendation(rec);
      } catch {
        setSizeRecommendation(null);
      }
    } catch (err) {
      setHardware({
        kind: "error",
        message: err instanceof Error ? err.message : String(err),
      });
    }
  }, []);

  const loadEnginesAndStatus = useCallback(async () => {
    const desktop = desktopRef.current;
    if (!desktop) return null;
    try {
      const [listRes, statusRes, logRes] = await Promise.all([
        desktop.listEngines(),
        desktop.getEngineStatus(),
        desktop.getEngineLogs(null, 300),
      ]);
      setEngines(listRes.engines);
      setEngineKind(listRes.settings.active_engine_kind ?? "llama_cpp");
      if (listRes.ollama) {
        setOllamaInfo(listRes.ollama);
        setOllamaPort(String(listRes.ollama.port || 11434));
        if (listRes.ollama.selected_model) {
          setOllamaModel(listRes.ollama.selected_model);
        }
      }
      setCustomPathInput(listRes.settings.custom_binary_path ?? "");
      if (listRes.settings.selected_engine_id) {
        setSelectedEngineId(listRes.settings.selected_engine_id);
      } else if (listRes.engines.length > 0) {
        setSelectedEngineId(listRes.engines[0].id);
      }
      setIdleMinutes(
        listRes.settings.idle_timeout_secs
          ? String(
              Math.max(
                1,
                Math.round(listRes.settings.idle_timeout_secs / 60),
              ),
            )
          : "0",
      );
      setAutoRestart(listRes.settings.auto_restart);
      setMaxRestarts(String(listRes.settings.max_restart_attempts ?? 2));
      setRequireApiKey(listRes.settings.require_api_key ?? true);
      if (
        !initialModelAppliedRef.current &&
        !modelPathRef.current &&
        listRes.settings.last_model_path
      ) {
        initialModelAppliedRef.current = true;
        setModelPath(listRes.settings.last_model_path);
      }
      setSnapshot(statusRes);
      setLogs(logRes.lines);
      setLogFilePath(logRes.log_file_path);
      return listRes;
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
      return null;
    }
  }, []);

  const loadProfiles = useCallback(
    async (targetModelPath: string, forceSyncDraft = false) => {
      const desktop = desktopRef.current;
      if (!desktop) return;
      const reqId = ++profilesSeqRef.current;
      try {
        const res = await desktop.listProfiles(
          targetModelPath.trim() ? targetModelPath.trim() : null,
        );
        if (reqId !== profilesSeqRef.current) return;
        setProfilesResponse(res);
        setActiveProfileId(res.active_profile_id);
        setHardware({ kind: "ready", data: res.hardware });
        const matched =
          res.profiles.find((p) => p.profile.id === res.active_profile_id) ??
          res.profiles[0];
        if (matched && (forceSyncDraft || !draftDirtyRef.current)) {
          setDraftConfig({
            ...matched.profile.config,
            model_path: targetModelPath.trim() || "model.gguf",
          });
          setDraftDirty(false);
        }
      } catch (err) {
        if (reqId !== profilesSeqRef.current) return;
        setEngineError(err instanceof Error ? err.message : String(err));
      }
    },
    [],
  );

  const refreshEnginesIfMissing = useCallback(() => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    if (engines.length > 0 && selectedEngine?.accepted) return;
    const now = Date.now();
    if (now - lastEngineRefreshRef.current < 2000) return;
    lastEngineRefreshRef.current = now;
    void loadEnginesAndStatus();
  }, [engines.length, selectedEngine?.accepted, loadEnginesAndStatus]);

  useEffect(() => {
    if (backend.kind !== "ready") return;
    const handleFocus = () => {
      refreshEnginesIfMissing();
    };
    window.addEventListener("focus", handleFocus);
    return () => window.removeEventListener("focus", handleFocus);
  }, [backend.kind, refreshEnginesIfMissing]);

  const runPlan = useCallback(
    async (
      pathToPlan: string,
      selectedCtx: string,
      selectedKv: KvCacheType,
    ) => {
      const desktop = desktopRef.current;
      const trimmed = pathToPlan.trim();
      if (!desktop || !trimmed) {
        return;
      }
      refreshEnginesIfMissing();
      const reqId = ++planSeqRef.current;
      const targetCtx =
        CONTEXT_OPTIONS.find((opt) => opt.value === selectedCtx)?.tokens ??
        null;
      setPlanner({ kind: "loading" });
      try {
        const result = await desktop.planModel(trimmed, targetCtx, selectedKv);
        if (reqId !== planSeqRef.current) return;
        setPlanner({ kind: "ready", data: result });
        setHardware({ kind: "ready", data: result.hardware });
      } catch (err) {
        if (reqId !== planSeqRef.current) return;
        setPlanner({
          kind: "error",
          message: err instanceof Error ? err.message : String(err),
        });
      }
    },
    [refreshEnginesIfMissing],
  );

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
        setHardware({ kind: "error", message: "" });
        return;
      }

      const { desktop, appInfo } = detected;
      desktopRef.current = desktop;
      setBackend({ kind: "ready", info: appInfo, desktop });

      void loadHardware();
      void loadSafety();
      void loadWebPanelStatus();
      void desktop
        .getParamCatalog()
        .then((cat) => {
          if (!cancelled) setParamCatalog(cat);
        })
        .catch(() => {});
      void desktop
        .getQuarantineNotices()
        .then((notices) => {
          if (!cancelled && notices.length > 0) {
            setQuarantineNotices(notices);
          }
        })
        .catch(() => {});

      const [engList, scanRes, onboardingDone] = await Promise.all([
        loadEnginesAndStatus(),
        loadModels(false),
        desktop.getOnboardingCompleted().catch(() => true),
      ]);
      if (!cancelled && !wizardAutoCheckedRef.current) {
        wizardAutoCheckedRef.current = true;
        const hasAccepted = Boolean(
          engList?.engines.some((eng) => eng.accepted),
        );
        const hasFolders = Boolean(scanRes && scanRes.folders.length > 0);
        if (!onboardingDone && (!hasAccepted || !hasFolders)) {
          setWizardOpen(true);
        }
      }
    });

    return () => {
      cancelled = true;
    };
  }, [
    loadHardware,
    loadSafety,
    loadWebPanelStatus,
    loadEnginesAndStatus,
    loadModels,
  ]);

  useEffect(() => {
    if (backend.kind !== "ready") return;
    void backend.desktop.setUiLanguage(currentLang).catch(() => {});
  }, [backend, currentLang]);

  useEffect(() => {
    const handleVisibility = () => {
      setDocumentHidden(document.hidden);
    };
    document.addEventListener("visibilitychange", handleVisibility);
    return () => {
      document.removeEventListener("visibilitychange", handleVisibility);
    };
  }, []);

  const effectiveTelemetryVisible =
    backend.kind === "ready" && telemetryPanelOpen && !documentHidden;

  useEffect(() => {
    if (!effectiveTelemetryVisible || backend.kind !== "ready") {
      return;
    }
    const desktop = backend.desktop;
    let cancelled = false;
    let unlistenTelemetry: (() => void) | undefined;

    void desktop
      .setTelemetryPanelVisible(true)
      .then((snap) => {
        if (!cancelled) {
          setTelemetrySnapshot(snap);
          setTelemetrySamples(snap.history.slice(-300));
        }
      })
      .catch(() => {});

    void desktop
      .listen<TelemetrySample>("telemetry://sample", (sample) => {
        if (!cancelled) {
          setTelemetrySamples((prev) =>
            appendTelemetrySample(prev, sample, 300),
          );
        }
      })
      .then((fn) => {
        if (cancelled) {
          fn();
        } else {
          unlistenTelemetry = fn;
        }
      });

    return () => {
      cancelled = true;
      if (unlistenTelemetry) {
        unlistenTelemetry();
      }
      void desktop.setTelemetryPanelVisible(false).catch(() => {});
    };
  }, [effectiveTelemetryVisible, backend]);

  const loadTunerStatus = useCallback(async (targetModelPath: string) => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    const reqId = ++tunerSeqRef.current;
    try {
      const res = await desktop.getTunerStatus(
        targetModelPath.trim() ? targetModelPath.trim() : null,
      );
      if (reqId !== tunerSeqRef.current) return;
      setTunerSnapshot(res);
    } catch {
      // Ignore outside Tauri runtime.
    }
  }, []);

  useEffect(() => {
    if (backend.kind !== "ready") return;
    const timer = window.setTimeout(() => {
      void loadProfiles(modelPath, false);
      void loadTunerStatus(modelPath);
    }, 250);
    return () => window.clearTimeout(timer);
  }, [
    backend.kind,
    modelPath,
    selectedEngine?.id,
    selectedEngine?.accepted,
    loadProfiles,
    loadTunerStatus,
  ]);

  useEffect(() => {
    if (backend.kind !== "ready" || !modelPath.trim()) return;
    const timer = window.setTimeout(() => {
      void runPlan(modelPath, ctxOption, kvType);
    }, 250);
    return () => window.clearTimeout(timer);
  }, [backend.kind, modelPath, ctxOption, kvType, runPlan]);

  useEffect(() => {
    if (backend.kind !== "ready") return;
    const desktop = backend.desktop;
    let cancelled = false;
    if (engineKind === "ollama") {
      const parsedPort = Number.parseInt(ollamaPort, 10);
      const effectivePort =
        Number.isFinite(parsedPort) && parsedPort >= 1 && parsedPort <= 65535
          ? parsedPort
          : 11434;
      const idleMins = Number.parseInt(idleMinutes, 10) || 0;
      const idleSecs = idleMins > 0 ? idleMins * 60 : null;
      const effectiveConfig = sanitizeConfigForOllamaLaunch(
        draftConfig,
        ollamaModel,
        effectivePort,
      );
      desktop
        .previewOllamaCommand(
          effectiveConfig,
          ollamaModel.trim() || null,
          idleSecs,
        )
        .then((res) => {
          if (!cancelled) {
            setPreview(res);
          }
        })
        .catch(() => {
          if (!cancelled) {
            setPreview(null);
          }
        });
    } else {
      const effectiveConfig: EngineConfig = {
        ...draftConfig,
        model_path: modelPath.trim() || draftConfig.model_path || "model.gguf",
      };
      desktop
        .previewEngineCommand(effectiveConfig)
        .then((res) => {
          if (!cancelled) {
            setPreview(res);
          }
        })
        .catch(() => {
          if (!cancelled) {
            setPreview(null);
          }
        });
    }
    return () => {
      cancelled = true;
    };
  }, [
    backend,
    engineKind,
    ollamaPort,
    ollamaModel,
    idleMinutes,
    selectedEngine?.id,
    selectedEngine?.accepted,
    draftConfig,
    modelPath,
  ]);

  useEffect(() => {
    if (backend.kind !== "ready") return;
    const desktop = backend.desktop;
    let cancelled = false;
    const unlisteners: Array<() => void> = [];

    const register = (promise: Promise<() => void>) => {
      void promise.then((fn) => {
        if (cancelled) {
          fn();
        } else {
          unlisteners.push(fn);
        }
      });
    };

    register(
      desktop.listen<SystemSafetySnapshot>("system://safety-updated", (payload) => {
        setSafety(payload);
      }),
    );
    register(
      desktop.listen("tray://start-requested", () => {
        setTrayStartNote(true);
      }),
    );
    register(
      desktop.listen<EngineRuntimeSnapshot>("engine://status", (payload) => {
        setSnapshot(payload);
      }),
    );
    register(
      desktop.listen<LogEntry>("engine://log", (payload) => {
        setLogs((prev) => {
          const next = [...prev, payload];
          return next.length > 1000 ? next.slice(next.length - 1000) : next;
        });
      }),
    );
    register(
      desktop.listen<ProfileChangedEvent>("profiles://active-changed", (payload) => {
        setActiveProfileId(payload.active_profile_id);
        setDraftDirty(false);
        void loadProfiles(modelPathRef.current, true);
      }),
    );
    register(
      desktop.listen<TunerRuntimeSnapshot>("tuner://progress", (payload) => {
        setTunerSnapshot(payload);
      }),
    );
    register(
      desktop.listen<TunerRuntimeSnapshot>("tuner://finished", (payload) => {
        setTunerSnapshot(payload);
        if (payload.state === "completed") {
          void loadProfiles(modelPathRef.current, true);
          void loadModels(false);
        }
      }),
    );
    register(
      desktop.listen<string[]>("state://quarantined", (payload) => {
        setQuarantineNotices(payload);
      }),
    );

    return () => {
      cancelled = true;
      for (const unlisten of unlisteners) {
        unlisten();
      }
    };
  }, [backend, loadProfiles, loadModels]);

  const handleLanguageChange = (lang: SupportedLanguage) => {
    void i18n.changeLanguage(lang);
    void desktopRef.current?.setUiLanguage(lang).catch(() => {});
  };

  const handleCompleteWizard = useCallback(async () => {
    setWizardOpen(false);
    try {
      await desktopRef.current?.setOnboardingCompleted(true);
    } catch {
      // Ignore outside Tauri runtime.
    }
  }, []);

  const handleConfigureWebPanel = async (
    enabled: boolean,
    port: number | null,
  ): Promise<WebPanelStatusSnapshot | null> => {
    const desktop = desktopRef.current;
    if (!desktop) return null;
    try {
      const snap = await desktop.configureWebPanel(enabled, port);
      setWebPanelStatus(snap);
      return snap;
    } catch (err) {
      await loadWebPanelStatus();
      throw err;
    }
  };

  const handleGenerateWebPanelLink = async (): Promise<
    WebPanelStatusSnapshot | null
  > => {
    const desktop = desktopRef.current;
    if (!desktop) return null;
    const snap = await desktop.generateWebPanelLink();
    setWebPanelStatus(snap);
    return snap;
  };

  const handleRotateWebPanelToken = async (): Promise<
    WebPanelStatusSnapshot | null
  > => {
    const desktop = desktopRef.current;
    if (!desktop) return null;
    const snap = await desktop.rotateWebPanelToken();
    setWebPanelStatus(snap);
    return snap;
  };

  const handleDismissRecovery = async () => {
    try {
      const next = await desktopRef.current?.dismissRecoveryNotice();
      if (next) setSafety(next);
    } catch {
      // Ignore outside Tauri runtime.
    }
  };

  const handleDismissQuarantine = async () => {
    setQuarantineNotices([]);
    try {
      await desktopRef.current?.dismissQuarantineNotices();
    } catch {
      // Ignore outside Tauri runtime.
    }
  };

  const handleBrowseModel = async () => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    try {
      const selected = await desktop.pickModelFile();
      if (typeof selected === "string" && selected.length > 0) {
        setModelPath(selected);
        setDraftDirty(false);
      }
    } catch (err) {
      setPlanner({
        kind: "error",
        message: err instanceof Error ? err.message : String(err),
      });
    }
  };

  const handleSelectEngine = async (id: string) => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    setSelectedEngineId(id);
    setProbe(null);
    setEngineError(null);
    try {
      const res = await desktop.selectEngine(id);
      setEngines(res.engines);
      if (res.ollama) setOllamaInfo(res.ollama);
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleEngineKindChange = async (kind: EngineKind) => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    setEngineKind(kind);
    setEngineError(null);
    try {
      const res = await desktop.setEngineKind(kind);
      setEngines(res.engines);
      setEngineKind(res.settings.active_engine_kind ?? kind);
      if (res.ollama) {
        setOllamaInfo(res.ollama);
        setOllamaPort(String(res.ollama.port || 11434));
        if (res.ollama.selected_model && !ollamaModel) {
          setOllamaModel(res.ollama.selected_model);
        }
      }
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleRefreshOllama = async () => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    setRefreshingOllama(true);
    setEngineError(null);
    try {
      const info = await desktop.getOllamaStatus();
      setOllamaInfo(info);
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    } finally {
      setRefreshingOllama(false);
    }
  };

  const handleBrowseOllamaBinary = async () => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    setEngineError(null);
    try {
      const res = await desktop.pickOllamaBinary();
      if (res) {
        setEngines(res.engines);
        setEngineKind(res.settings.active_engine_kind ?? "ollama");
        if (res.ollama) {
          setOllamaInfo(res.ollama);
        }
      }
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleClearOllamaBinary = async () => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    setEngineError(null);
    try {
      const res = await desktop.clearOllamaBinary();
      setEngines(res.engines);
      if (res.ollama) {
        setOllamaInfo(res.ollama);
      }
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleClearCustomPath = async () => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    setEngineError(null);
    try {
      const res = await desktop.clearCustomEnginePath();
      setEngines(res.engines);
      setCustomPathInput("");
      setSelectedEngineId(
        res.settings.selected_engine_id ?? res.engines[0]?.id ?? "",
      );
      await loadHardware();
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleBrowseBinary = async () => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    setEngineError(null);
    try {
      const res = await desktop.pickCustomEngineBinary();
      if (res) {
        setEngines(res.engines);
        setCustomPathInput(res.settings.custom_binary_path ?? "");
        if (res.settings.selected_engine_id) {
          setSelectedEngineId(res.settings.selected_engine_id);
        }
        await loadHardware();
      }
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleAcceptEngine = async (id: string) => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    setEngineError(null);
    try {
      await desktop.acceptManagedEngine(id);
      await loadEnginesAndStatus();
      await loadHardware();
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleProbe = async () => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    setProbing(true);
    setEngineError(null);
    try {
      const res = await desktop.probeEngine();
      setProbe(res);
      await loadProfiles(modelPath, false);
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    } finally {
      setProbing(false);
    }
  };

  const handleCheckReleases = async (): Promise<ReleaseCatalog | null> => {
    const desktop = desktopRef.current;
    if (!desktop) return null;
    setEngineError(null);
    try {
      return await desktop.fetchLlamaReleases();
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
      return null;
    }
  };

  const handleDownloadRelease = async (
    catalog: ReleaseCatalog,
    assetName: string,
  ): Promise<InstalledEngineEntry | null> => {
    const desktop = desktopRef.current;
    if (!desktop) return null;
    setEngineError(null);
    try {
      const entry = await desktop.downloadLlamaRelease(catalog.tag, assetName);
      await loadEnginesAndStatus();
      await loadHardware();
      return entry;
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
      return null;
    }
  };

  const handleSelectProfile = async (profileId: string) => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    setEngineError(null);
    setActiveProfileId(profileId);
    const localMatch = profilesResponse?.profiles.find(
      (p) => p.profile.id === profileId,
    );
    if (localMatch) {
      setDraftConfig({
        ...localMatch.profile.config,
        model_path: modelPath.trim() || "model.gguf",
      });
      setDraftDirty(false);
    }
    try {
      const res = await desktop.setActiveProfile(profileId, false);
      setProfilesResponse(res);
      setActiveProfileId(res.active_profile_id);
      const synced = res.profiles.find(
        (p) => p.profile.id === res.active_profile_id,
      );
      if (synced) {
        setDraftConfig({
          ...synced.profile.config,
          model_path: modelPath.trim() || "model.gguf",
        });
        setDraftDirty(false);
      }
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleResetToProfile = () => {
    const matched = profilesResponse?.profiles.find(
      (p) => p.profile.id === activeProfileId,
    );
    if (matched) {
      setDraftConfig({
        ...matched.profile.config,
        model_path: modelPath.trim() || "model.gguf",
      });
      setDraftDirty(false);
    }
  };

  const handleSaveCustomProfile = async (
    id: string | null,
    name: string,
    goal: OptimizationGoal,
    description: string | null,
    config: EngineConfig,
  ) => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    setEngineError(null);
    try {
      const res = await desktop.saveCustomProfile(
        id,
        name,
        goal,
        description,
        config,
      );
      setProfilesResponse(res);
      setActiveProfileId(res.active_profile_id);
      setDraftDirty(false);
      await loadProfiles(modelPath, true);
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleDeleteCustomProfile = async (profileId: string) => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    setEngineError(null);
    try {
      const res = await desktop.deleteCustomProfile(profileId);
      setProfilesResponse(res);
      setActiveProfileId(res.active_profile_id);
      setDraftDirty(false);
      await loadProfiles(modelPath, true);
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleExportProfile = async (profileId: string) => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    setEngineError(null);
    try {
      await desktop.exportProfileJson(
        profileId,
        modelPath.trim() ? modelPath.trim() : null,
      );
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleImportProfile = async () => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    setEngineError(null);
    try {
      const imported = await desktop.importProfileJson();
      if (!imported) return;
      setDraftDirty(false);
      await loadProfiles(modelPath, true);
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleRequireApiKeyChange = async (next: boolean) => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    setRequireApiKey(next);
    setEngineError(null);
    try {
      const res = await desktop.setEngineRequireApiKey(next);
      setRequireApiKey(res.settings.require_api_key ?? next);
    } catch (err) {
      setRequireApiKey(!next);
      setEngineError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleCopyApiKey = async (): Promise<boolean> => {
    const desktop = desktopRef.current;
    if (!desktop) return false;
    try {
      const key = await desktop.getActiveEngineApiKey();
      if (!key) return false;
      await navigator.clipboard.writeText(key);
      return true;
    } catch {
      return false;
    }
  };

  const handleOpenWebPanelChat = async () => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    setEngineError(null);
    try {
      const chatUrl = await desktop.generateWebPanelChatLink();
      window.open(chatUrl, "_blank", "noopener,noreferrer");
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    }
  };

  const buildLifecycleOptions = () => {
    const idleMins = Number.parseInt(idleMinutes, 10) || 0;
    return {
      idle_timeout_secs: idleMins > 0 ? idleMins * 60 : null,
      auto_restart: {
        enabled: autoRestart,
        max_attempts: Number.parseInt(maxRestarts, 10) || 2,
        backoff_ms: 500,
      },
      startup_timeout_secs: 120,
      require_api_key: requireApiKey,
      ...(safety
        ? {
            system_tuning: {
              switch_power_plan: safety.switch_power_plan,
              switch_power_plan_on_battery: safety.switch_power_plan_on_battery,
              process_priority: safety.process_priority,
              dry_run: safety.dry_run,
            },
          }
        : {}),
    };
  };

  const handleLaunch = async (useDraftOverride: boolean) => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    if (engineKind === "ollama") {
      setBusyAction(true);
      setEngineError(null);
      try {
        const parsedPort = Number.parseInt(ollamaPort, 10);
        const effectivePort =
          Number.isFinite(parsedPort) && parsedPort >= 1 && parsedPort <= 65535
            ? parsedPort
            : 11434;
        const baseProfile = profilesResponse?.profiles.find(
          (p) => p.profile.id === activeProfileId,
        )?.profile.config;
        const baseCfg = useDraftOverride
          ? draftConfig
          : (baseProfile ?? draftConfig);
        const ollamaConfig = sanitizeConfigForOllamaLaunch(
          baseCfg,
          ollamaModel,
          effectivePort,
        );
        const snap = await desktop.startOllamaEngine(
          ollamaConfig,
          ollamaModel.trim() || null,
          buildLifecycleOptions(),
        );
        setSnapshot(snap);
        await loadSafety();
      } catch (err) {
        setEngineError(err instanceof Error ? err.message : String(err));
      } finally {
        setBusyAction(false);
      }
      return;
    }
    if (!modelPath.trim()) {
      setEngineError(t("engine.errors.modelRequired"));
      return;
    }
    setBusyAction(true);
    setEngineError(null);
    try {
      const snap = await desktop.launchWithProfile(
        activeProfileId,
        modelPath.trim(),
        useDraftOverride
          ? { ...draftConfig, model_path: modelPath.trim() }
          : null,
        buildLifecycleOptions(),
      );
      setSnapshot(snap);
      await loadSafety();
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyAction(false);
    }
  };

  const handleStop = async () => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    setBusyAction(true);
    setEngineError(null);
    try {
      const snap = await desktop.stopEngine();
      setSnapshot(snap);
      await loadSafety();
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyAction(false);
    }
  };

  const handleRestart = async () => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    setBusyAction(true);
    setEngineError(null);
    try {
      const snap = await desktop.restartEngine();
      setSnapshot(snap);
      await loadSafety();
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyAction(false);
    }
  };

  const handleRefreshLogs = async () => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    try {
      const res = await desktop.getEngineLogs(null, 300);
      setLogs(res.lines);
      setLogFilePath(res.log_file_path);
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleClearLogs = async () => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    try {
      await desktop.clearEngineLogs();
      setLogs([]);
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    }
  };

  const activeGoal: OptimizationGoal = useMemo(() => {
    const matched = profilesResponse?.profiles.find(
      (p) => p.profile.id === activeProfileId,
    );
    return matched?.profile.goal ?? "fast";
  }, [profilesResponse, activeProfileId]);

  const handleStartOptimize = async (options: TunerStartOptions) => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    setEngineError(null);
    try {
      const snap = await desktop.startAutotune(
        modelPath.trim(),
        activeGoal,
        options,
      );
      setTunerSnapshot(snap);
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleCancelOptimize = async () => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    try {
      const snap = await desktop.cancelAutotune();
      setTunerSnapshot(snap);
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleDiscardCheckpoint = async () => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    try {
      const snap = await desktop.clearTunerCheckpoint();
      setTunerSnapshot(snap);
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleClearBenchCache = async () => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    try {
      const snap = await desktop.clearBenchCache();
      setTunerSnapshot(snap);
      await loadProfiles(modelPath, true);
      await loadModels(false);
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleAddModelFolder = async () => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    setModelsScanning(true);
    setModelsError(null);
    try {
      const res = await desktop.addModelFolder();
      if (res) {
        setModelScan(res);
      }
    } catch (err) {
      setModelsError(err instanceof Error ? err.message : String(err));
    } finally {
      setModelsScanning(false);
    }
  };

  const handleRemoveModelFolder = async (folder: string) => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    setModelsScanning(true);
    setModelsError(null);
    try {
      const res = await desktop.removeModelFolder(folder);
      setModelScan(res);
    } catch (err) {
      setModelsError(err instanceof Error ? err.message : String(err));
    } finally {
      setModelsScanning(false);
    }
  };

  const handleSelectExploredModel = (path: string) => {
    setModelPath(path);
    setDraftDirty(false);
  };

  const handleOptimizeExploredModel = async (path: string) => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    setModelPath(path);
    setDraftDirty(false);
    setEngineError(null);
    try {
      const snap = await desktop.startAutotune(path.trim(), activeGoal, {});
      setTunerSnapshot(snap);
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleLaunchExploredModel = async (path: string) => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    setModelPath(path);
    setDraftDirty(false);
    setBusyAction(true);
    setEngineError(null);
    try {
      const snap = await desktop.launchWithProfile(
        activeProfileId,
        path.trim(),
        null,
        buildLifecycleOptions(),
      );
      setSnapshot(snap);
      await loadSafety();
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyAction(false);
    }
  };

  const handleFormSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    void runPlan(modelPath, ctxOption, kvType);
  };

  const unknownText = t("common.unknown");
  const engineActive =
    snapshot !== null &&
    (snapshot.status.state === "starting" ||
      snapshot.status.state === "running" ||
      snapshot.status.state === "unhealthy");
  const activeEndpoint =
    snapshot?.status.state === "running" ? snapshot.status.endpoint : null;
  const modifiedPowerPlan = useMemo(
    () => getActiveModifiedPowerPlan(safety),
    [safety],
  );
  const directoryPermissionWarnings = useMemo(
    () =>
      (safety?.runtime_warnings ?? []).filter(
        (w) => w.code === "directory_permissions_failed",
      ),
    [safety],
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
        <div className="app-topbar">
          <header className="app-header">
            <div className="brand-lockup">
              <div className="brand-text-group">
                <h1 className="app-title">
                  <BrandLogo size={30} suffix={t("brand.webTag")} />
                </h1>
                <p className="app-subtitle">{t("webPanel.viewBadge")}</p>
              </div>
            </div>
            <div className="header-controls">
              <HeaderMenu
                currentLang={currentLang}
                onLanguageChange={(lang) => void i18n.changeLanguage(lang)}
              />
            </div>
          </header>
        </div>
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
        aria-hidden={wizardOpen || advancedWarningOpen || undefined}
      >
      <a className="skip-link" href="#main-content">
        {t("a11y.skipToContent")}
      </a>

      <div className="app-topbar">
        <header className="app-header">
          <div className="brand-lockup">
            <div className="brand-text-group">
              <div className="badge-row">
                <h1 className="app-title">
                  <BrandLogo size={30} suffix={t("brand.desktopTag")} />
                </h1>
                {webPanelStatus?.running && webPanelStatus.active_port && (
                  <span className="badge badge-ok">
                    <Globe size={12} aria-hidden="true" />
                    {t("webPanel.activeHeaderBadge", {
                      host: webPanelStatus.bind_host,
                      port: webPanelStatus.active_port,
                    })}
                  </span>
                )}
              </div>
              <p className="app-subtitle">{t("app.subtitle")}</p>
            </div>
          </div>

          <div className="header-controls">
            {backend.kind === "ready" && (
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                onClick={() => setWizardOpen(true)}
              >
                <Compass size={14} aria-hidden="true" />
                {t("app.openWizard")}
              </button>
            )}

            <HeaderMenu
              currentLang={currentLang}
              onLanguageChange={handleLanguageChange}
              mode={mode}
              onModeChange={handleRequestModeChange}
            />
          </div>
        </header>
      </div>

      <main id="main-content" className="app-shell">

      {(engineActive || modifiedPowerPlan !== null) && (
        <section className="active-session-banner" role="status">
          <div className="recovery-banner-header">
            <div className="badge-row">
              {engineActive && (
                <span className="badge badge-ok">
                  <CheckCircle2 size={12} aria-hidden="true" />
                  {activeEndpoint
                    ? t("safety.activeBannerEngineEndpoint", {
                        endpoint: sanitizeDisplayText(activeEndpoint),
                      })
                    : t("safety.activeBannerEngineActive")}
                </span>
              )}
              {modifiedPowerPlan !== null && (
                <span className="badge badge-warn">
                  <AlertTriangle size={12} aria-hidden="true" />
                  {t("safety.activeBannerPowerModifiedBadge", {
                    plan: sanitizeDisplayText(modifiedPowerPlan.appliedName),
                  })}
                </span>
              )}
            </div>
            {engineActive && (
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                onClick={() => void handleStop()}
              >
                <Square size={13} aria-hidden="true" />
                {t("engine.stop")}
              </button>
            )}
          </div>
          {engineActive && safety?.supports_tray && (
            <p className="recovery-banner-body">
              {t("safety.activeBannerTrayNote")}
            </p>
          )}
          {modifiedPowerPlan !== null && (
            <p className="recovery-banner-body">
              {t("safety.activeBannerPowerModifiedNote", {
                applied: sanitizeDisplayText(modifiedPowerPlan.appliedName),
                original: sanitizeDisplayText(modifiedPowerPlan.originalName),
              })}
            </p>
          )}
        </section>
      )}

      {safety?.last_recovery?.found_pending_entries &&
        !safety.recovery_dismissed && (
          <section className="recovery-banner" role="alert">
            <div className="recovery-banner-header">
              <strong className="inline-flex items-center gap-2">
                <AlertTriangle size={16} aria-hidden="true" />
                {safety.last_recovery.journal_error
                  ? t("recovery.corruptTitle")
                  : t("recovery.title")}
              </strong>
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                onClick={() => void handleDismissRecovery()}
              >
                {t("recovery.dismiss")}
              </button>
            </div>
            <p className="recovery-banner-body">
              {safety.last_recovery.journal_error
                ? t("recovery.corruptMessage", {
                    error: sanitizeDisplayText(safety.last_recovery.journal_error),
                  })
                : safety.last_recovery.dry_run
                  ? t("recovery.dryRunMessage")
                  : safety.last_recovery.recovered
                    ? t("recovery.recoveredMessage")
                    : t("recovery.pendingMessage")}
            </p>
            {safety.last_recovery.restored_actions.length > 0 && (
              <ul className="warning-list">
                {safety.last_recovery.restored_actions.map((act, idx) => (
                  <li key={`${act.kind}-${idx}`}>
                    {formatRestoredActionSummary(act, t)}
                  </li>
                ))}
              </ul>
            )}
            {safety.last_recovery.warnings.length > 0 && (
              <ul className="warning-list">
                {safety.last_recovery.warnings.map((w, idx) => (
                  <li key={`${w.code}-${idx}`}>
                    {formatSafetyWarning(w, t)}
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

      {!dirWarningsDismissed && (
        <DirectoryPermissionsBanner
          warnings={directoryPermissionWarnings}
          onDismiss={() => setDirWarningsDismissed(true)}
        />
      )}

      {quarantineNotices.length > 0 && (() => {
        const isNewerNotice = (n: string) =>
          n.includes("created by a newer version of SpeedIA");
        const allNewer = quarantineNotices.every(isNewerNotice);
        const someNewer = quarantineNotices.some(isNewerNotice);
        const titleKey = allNewer
          ? "recovery.newerSchemaTitle"
          : someNewer
            ? "recovery.stateNoticesTitle"
            : "recovery.quarantineTitle";
        const messageKey = allNewer
          ? "recovery.newerSchemaMessage"
          : someNewer
            ? "recovery.stateNoticesMessage"
            : "recovery.quarantineMessage";
        return (
          <section className="warning-banner" role="alert">
            <div className="recovery-banner-header">
              <strong>{t(titleKey)}</strong>
              <button
                type="button"
                className="btn btn-secondary"
                onClick={() => void handleDismissQuarantine()}
              >
                {t("recovery.dismiss")}
              </button>
            </div>
            <p className="recovery-banner-body">{t(messageKey)}</p>
            <ul className="warning-list">
              {quarantineNotices.map((notice, idx) => (
                <li key={`q-${idx}`}>{sanitizeDisplayText(notice)}</li>
              ))}
            </ul>
          </section>
        );
      })()}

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
                    tunerSnapshot?.state === "running"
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
                  <p className="mode-hero-desc">{t("brand.heroDescription")}</p>
                </div>
              </div>
              <div className="badge-row">
                <span className="badge badge-info">
                  <Terminal size={12} aria-hidden="true" />
                  {engineKind === "ollama"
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
              setDraftDirty(false);
            }}
            onBrowseModel={handleBrowseModel}
            onAnalyzeModel={() => runPlan(modelPath, ctxOption, kvType)}
            plannerLoading={planner.kind === "loading"}
            plannerError={planner.kind === "error" ? planner.message : null}
            plannerResult={planner.kind === "ready" ? planner.data : null}
            selectedEngine={selectedEngine}
            onAcceptEngine={handleAcceptEngine}
            onBrowseEngineBinary={handleBrowseBinary}
            onCheckReleases={handleCheckReleases}
            onDownloadRelease={handleDownloadRelease}
            profilesResponse={profilesResponse}
            activeProfileId={activeProfileId}
            onSelectProfile={handleSelectProfile}
            preview={preview}
            snapshot={snapshot}
            logs={logs}
            onClearLogs={handleClearLogs}
            onLaunch={() => handleLaunch(false)}
            onStop={handleStop}
            onRestart={handleRestart}
            busyAction={busyAction}
            errorMsg={engineError}
            onSwitchToAdvanced={() => handleRequestModeChange("advanced")}
            tunerSnapshot={tunerSnapshot}
            onStartOptimize={handleStartOptimize}
            onCancelOptimize={handleCancelOptimize}
            onDiscardCheckpoint={handleDiscardCheckpoint}
            onClearBenchCache={handleClearBenchCache}
            modelExplorer={{
              scanResult: modelScan,
              scanning: modelsScanning,
              errorMsg: modelsError,
              onAddFolder: handleAddModelFolder,
              onRemoveFolder: handleRemoveModelFolder,
              onRescan: async () => {
                await loadModels(true);
              },
              onSelectModel: handleSelectExploredModel,
              onOptimizeModel: handleOptimizeExploredModel,
              onLaunchModel: handleLaunchExploredModel,
            }}
            engineKind={engineKind}
            onEngineKindChange={handleEngineKindChange}
            ollamaInfo={ollamaInfo}
            ollamaPort={ollamaPort}
            onOllamaPortChange={setOllamaPort}
            ollamaModel={ollamaModel}
            onOllamaModelChange={setOllamaModel}
            refreshingOllama={refreshingOllama}
            onRefreshOllama={handleRefreshOllama}
            onBrowseOllamaBinary={handleBrowseOllamaBinary}
            sizeRecommendation={sizeRecommendation}
            webPanelRunning={Boolean(webPanelStatus?.running)}
            onOpenWebPanelChat={handleOpenWebPanelChat}
            onCopyApiKey={handleCopyApiKey}
          />

          <TelemetryPanel
            visible={telemetryPanelOpen}
            onToggleVisible={() => setTelemetryPanelOpen((prev) => !prev)}
            engineActive={engineActive}
            snapshot={telemetrySnapshot}
            samples={telemetrySamples}
          />

          <WebPanelSettingsPanel
            status={webPanelStatus}
            onConfigure={handleConfigureWebPanel}
            onGenerateLink={handleGenerateWebPanelLink}
            onRotateToken={handleRotateWebPanelToken}
            onRefresh={loadWebPanelStatus}
          />
        </>
      )}

      {backend.kind === "ready" && mode === "advanced" && (
        <>
          <nav
            className="quick-jump-nav"
            aria-label={t("nav.quickJumpLabel")}
          >
            {engineKind !== "ollama" && (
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
            {engineKind !== "ollama" && (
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

          {engineKind === "ollama" ? (
            <section className="card" role="note">
              <h2 className="card-title">
                {t("ollama.advancedGgufToolsHeading")}
              </h2>
              <p className="card-muted">
                {t("ollama.advancedGgufToolsNotice")}
              </p>
            </section>
          ) : (
            <ModelExplorerPanel
              scanResult={modelScan}
              scanning={modelsScanning}
              errorMsg={modelsError}
              selectedModelPath={modelPath}
              busyAction={busyAction}
              tunerRunning={tunerSnapshot?.state === "running"}
              sizeRecommendation={sizeRecommendation}
              onAddFolder={handleAddModelFolder}
              onRemoveFolder={handleRemoveModelFolder}
              onRescan={async () => {
                await loadModels(true);
              }}
              onSelectModel={handleSelectExploredModel}
              onOptimizeModel={handleOptimizeExploredModel}
              onLaunchModel={handleLaunchExploredModel}
            />
          )}

          <TelemetryPanel
            visible={telemetryPanelOpen}
            onToggleVisible={() => setTelemetryPanelOpen((prev) => !prev)}
            engineActive={engineActive}
            snapshot={telemetrySnapshot}
            samples={telemetrySamples}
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
                  <dd className="mono-text">{backend.info.version}</dd>
                </div>
                <div className="status-item">
                  <dt>{t("status.platform")}</dt>
                  <dd className="status-platform">
                    <span>{backend.info.platform}</span>
                    <span
                      className={
                        backend.info.platform_supported
                          ? "badge badge-ok"
                          : "badge badge-warn"
                      }
                    >
                      {backend.info.platform_supported ? (
                        <CheckCircle2 size={12} aria-hidden="true" />
                      ) : (
                        <AlertTriangle size={12} aria-hidden="true" />
                      )}
                      {backend.info.platform_supported
                        ? t("status.supported")
                        : t("status.unsupported")}
                    </span>
                  </dd>
                </div>
              </dl>
            </div>
          </section>

          <section className="card" aria-labelledby="hardware-heading">
            <div className="card-header-row">
              <div className="card-title-row">
                <span className="section-icon-box" aria-hidden="true">
                  <Cpu size={16} />
                </span>
                <h2 id="hardware-heading" className="card-title">
                  {t("hardware.heading")}
                </h2>
              </div>
              <div className="badge-row">
                <button
                  type="button"
                  className="btn btn-secondary btn-sm"
                  disabled={hardware.kind !== "ready"}
                  onClick={() => void handleCopyHwProfile()}
                >
                  {hwProfileStatus === "copied" ? (
                    <Check size={13} aria-hidden="true" />
                  ) : (
                    <Copy size={13} aria-hidden="true" />
                  )}
                  {t("hwProfile.copyButton")}
                </button>
                <button
                  type="button"
                  className="btn btn-secondary btn-sm"
                  disabled={hardware.kind === "loading"}
                  onClick={() => void loadHardware()}
                >
                  <RefreshCw size={13} aria-hidden="true" />
                  {hardware.kind === "loading"
                    ? t("hardware.refreshing")
                    : t("hardware.refresh")}
                </button>
              </div>
            </div>

            <div className="card-body">
            <div className="sr-only" role="status" aria-live="polite" aria-atomic="true">
              {hwProfileStatus === "copied"
                ? t("hwProfile.copied")
                : hwProfileStatus === "failed"
                  ? t("hwProfile.copyFailed")
                  : ""}
            </div>
            {hwProfileStatus === "copied" && (
              <p className="success-banner" role="status">
                {t("hwProfile.copied")}
              </p>
            )}
            {hwProfileStatus === "failed" && (
              <p className="error-banner" role="alert">
                {t("hwProfile.copyFailed")}
              </p>
            )}

            {hardware.kind === "loading" && (
              <p className="card-muted">{t("hardware.loading")}</p>
            )}

            {hardware.kind === "error" && (
              <p className="error-banner" role="alert">
                {t("hardware.error")} {formatUserError(hardware.message, t)}
              </p>
            )}

            {hardware.kind === "ready" && (
              <div className="stack-md">
                <dl className="status-grid">
                  <div className="status-item">
                    <dt>{t("hardware.cpu")}</dt>
                    <dd>
                      {renderDetected(
                        hardware.data.cpu.model,
                        (v) => v,
                        unknownText,
                      )}{" "}
                      <span className="muted-inline">
                        ({hardware.data.cpu.arch})
                      </span>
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
                      {renderDetected(
                        hardware.data.os.name,
                        (v) => v,
                        unknownText,
                      )}
                    </dd>
                  </div>
                </dl>

                <div className="subsection">
                  <h3 className="subsection-title">
                    {t("hardware.gpusHeading")}
                  </h3>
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
                              {renderDetected(
                                gpu.vram_total_bytes,
                                formatBytes,
                                unknownText,
                              )}
                            </span>
                            <span>
                              {t("hardware.vramFree")}:{" "}
                              {renderDetected(
                                gpu.vram_free_bytes,
                                formatBytes,
                                unknownText,
                              )}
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
                              {renderDetected(
                                gpu.backend,
                                (v) => v,
                                unknownText,
                              )}
                            </span>
                          </div>
                        </li>
                      ))}
                    </ul>
                  )}
                  {hardware.data.gpu_detection_note && (
                    <p className="note-muted">
                      {formatGpuDetectionNote(
                        hardware.data.gpu_detection_note,
                        hardware.data.gpu_detection_note_code,
                        t,
                      )}
                    </p>
                  )}
                </div>
              </div>
            )}
            </div>
          </section>

          <section className="card" aria-labelledby="planner-heading">
            <div className="card-header-row">
              <div className="card-title-row">
                <span className="section-icon-box" aria-hidden="true">
                  <HardDrive size={16} />
                </span>
                <div className="card-title-text">
                  <h2 id="planner-heading" className="card-title">
                    {t("planner.heading")}
                  </h2>
                  <p className="card-muted">{t("planner.description")}</p>
                </div>
              </div>
            </div>

            <div className="card-body">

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
                    onChange={(e) => {
                      setModelPath(e.target.value);
                      setDraftDirty(false);
                    }}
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
                    onChange={(e) =>
                      setKvType(e.target.value as KvCacheType)
                    }
                  >
                    <option value="f16">{t("planner.kvTypes.f16")}</option>
                    <option value="q8_0">{t("planner.kvTypes.q8_0")}</option>
                    <option value="q4_0">{t("planner.kvTypes.q4_0")}</option>
                  </select>
                </div>

                <div className="control-action">
                  <button
                    type="submit"
                    className="btn btn-primary"
                    disabled={
                      planner.kind === "loading" ||
                      modelPath.trim().length === 0
                    }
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
                {t("planner.error")} {formatUserError(planner.message, t)}
              </p>
            )}

            {planner.kind === "ready" && (
              <div className="stack-md plan-results">
                <div className="verdict-banner">
                  <div>
                    <span
                      className={verdictBadgeClass(planner.data.plan.status)}
                    >
                      {planner.data.plan.status === "fits" && (
                        <CheckCircle2 size={12} aria-hidden="true" />
                      )}
                      {planner.data.plan.status === "fits_tight" && (
                        <AlertTriangle size={12} aria-hidden="true" />
                      )}
                      {planner.data.plan.status === "does_not_fit" && (
                        <XCircle size={12} aria-hidden="true" />
                      )}
                      {t(`planner.verdict.${planner.data.plan.status}`)}
                    </span>
                    <div className="verdict-model-name">
                      {planner.data.model.metadata.name ??
                        planner.data.model.path}
                    </div>
                  </div>
                  <div className="verdict-metrics">
                    <div>
                      <span className="metric-label">
                        {t("planner.targetContext")}
                      </span>
                      <strong>
                        {formatTokens(planner.data.plan.target_ctx)}
                      </strong>
                    </div>
                    <div>
                      <span className="metric-label">
                        {t("planner.maxContext")}
                      </span>
                      <strong>
                        {formatTokens(planner.data.plan.max_context_tokens)}
                      </strong>
                    </div>
                  </div>
                </div>

                <p className="note-muted">{t("planner.kvUpperBoundNote")}</p>

                <div className="subsection">
                  <h3 className="subsection-title">
                    {t("planner.modelSummary")}
                  </h3>
                  <dl className="status-grid">
                    <div className="status-item">
                      <dt>{t("planner.modelArch")}</dt>
                      <dd>{planner.data.model.metadata.architecture}</dd>
                    </div>
                    <div className="status-item">
                      <dt>{t("planner.modelQuant")}</dt>
                      <dd>
                        {formatQuantization(
                          planner.data.model.metadata.quantization,
                          unknownText.toUpperCase(),
                        )}
                      </dd>
                    </div>
                    <div className="status-item">
                      <dt>{t("planner.modelSize")}</dt>
                      <dd>
                        {formatBytes(planner.data.model.file_size_bytes)}
                      </dd>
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
                      <dd>
                        {formatTokens(
                          planner.data.model.metadata.context_length,
                        )}
                      </dd>
                    </div>
                    <div className="status-item">
                      <dt>{t("planner.modelMoe")}</dt>
                      <dd>
                        {planner.data.model.metadata.expert_count &&
                        planner.data.model.metadata.expert_count > 1
                          ? t("planner.modelMoeValue", {
                              experts:
                                planner.data.model.metadata.expert_count,
                              active:
                                planner.data.model.metadata
                                  .expert_used_count ?? 0,
                            })
                          : t("common.no")}
                      </dd>
                    </div>
                  </dl>
                </div>

                <div className="breakdown-grid">
                  <div className="breakdown-card">
                    <div className="breakdown-header">
                      <h3 className="subsection-title">
                        {t("planner.ramBreakdown")}
                      </h3>
                      <span className="muted-inline">
                        {formatPercent(
                          planner.data.plan.ram.required_bytes,
                          planner.data.plan.ram.budget_bytes,
                        )}
                      </span>
                    </div>
                    <p className="note-muted">
                      {t("planner.requiredVsBudget", {
                        required: formatBytes(
                          planner.data.plan.ram.required_bytes,
                        ),
                        budget: formatBytes(planner.data.plan.ram.budget_bytes),
                      })}
                    </p>
                    <dl className="mini-kv-list">
                      <div>
                        <dt>{t("planner.weights")}</dt>
                        <dd>
                          {formatBytes(
                            planner.data.plan.ram.model_weights_bytes,
                          )}
                        </dd>
                      </div>
                      <div>
                        <dt>{t("planner.kvCache")}</dt>
                        <dd>
                          {formatBytes(planner.data.plan.ram.kv_cache_bytes)}
                        </dd>
                      </div>
                      <div>
                        <dt>{t("planner.computeBuffers")}</dt>
                        <dd>
                          {formatBytes(
                            planner.data.plan.ram.compute_buffers_bytes,
                          )}
                        </dd>
                      </div>
                      <div>
                        <dt>{t("planner.osReserve")}</dt>
                        <dd>
                          {formatBytes(planner.data.plan.ram.os_reserve_bytes)}
                        </dd>
                      </div>
                    </dl>
                  </div>

                  {planner.data.plan.vram && (
                    <div className="breakdown-card">
                      <div className="breakdown-header">
                        <h3 className="subsection-title">
                          {t("planner.vramBreakdown")} (
                          {planner.data.plan.vram.gpu_name})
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
                          required: formatBytes(
                            planner.data.plan.vram.required_bytes,
                          ),
                          budget: formatBytes(
                            planner.data.plan.vram.budget_bytes,
                          ),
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
                          <dd>
                            {formatBytes(
                              planner.data.plan.vram.model_weights_bytes,
                            )}
                          </dd>
                        </div>
                        <div>
                          <dt>{t("planner.kvCache")}</dt>
                          <dd>
                            {formatBytes(planner.data.plan.vram.kv_cache_bytes)}
                          </dd>
                        </div>
                        <div>
                          <dt>{t("planner.computeBuffers")}</dt>
                          <dd>
                            {formatBytes(
                              planner.data.plan.vram.compute_buffers_bytes,
                            )}
                          </dd>
                        </div>
                      </dl>
                    </div>
                  )}
                </div>

                {planner.data.plan.warnings.length > 0 && (
                  <div className="subsection">
                    <h3 className="subsection-title">
                      {t("planner.warningsHeading")}
                    </h3>
                    <ul className="warning-list">
                      {planner.data.plan.warnings.map((w, idx) => (
                        <li key={`${w.code}-${idx}`}>
                          {formatPlanWarning(w, t)}
                        </li>
                      ))}
                    </ul>
                  </div>
                )}

                {planner.data.plan.alternatives.length > 0 && (
                  <div className="subsection">
                    <h3 className="subsection-title">
                      {t("planner.alternativesHeading")}
                    </h3>
                    <ul className="alt-list">
                      {planner.data.plan.alternatives.map((alt, idx) => (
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

          {engineKind !== "ollama" && (
            <TunerPanel
              modelPath={modelPath}
              hasAcceptedEngine={Boolean(selectedEngine?.accepted)}
              goal={activeGoal}
              snapshot={tunerSnapshot}
              onStartOptimize={handleStartOptimize}
              onCancelOptimize={handleCancelOptimize}
              onDiscardCheckpoint={handleDiscardCheckpoint}
              onClearCache={handleClearBenchCache}
              onSelectProfile={handleSelectProfile}
            />
          )}

          <AdvancedParamsPanel
            lang={currentLang}
            catalog={paramCatalog}
            profilesResponse={profilesResponse}
            activeProfileId={activeProfileId}
            draftConfig={draftConfig}
            supportedFlags={
              probe?.supported_flags ??
              profilesResponse?.supported_flags ??
              null
            }
            preview={preview}
            snapshot={snapshot}
            busyAction={busyAction}
            hasAcceptedEngine={
              engineKind === "ollama"
                ? Boolean(ollamaInfo?.installed)
                : Boolean(selectedEngine?.accepted)
            }
            modelPath={modelPath}
            engineKind={engineKind}
            onDraftChange={(next) => {
              setDraftConfig(next);
              setDraftDirty(true);
            }}
            onSelectProfile={handleSelectProfile}
            onResetToProfile={handleResetToProfile}
            onSaveCustomProfile={handleSaveCustomProfile}
            onDeleteCustomProfile={handleDeleteCustomProfile}
            onExportProfile={handleExportProfile}
            onImportProfile={handleImportProfile}
            onLaunch={() => handleLaunch(true)}
            onStop={handleStop}
            onRestart={handleRestart}
          />

          <EnginePanel
            engines={engines}
            selectedEngine={selectedEngine}
            customPathInput={customPathInput}
            onSelectEngine={handleSelectEngine}
            onClearCustomPath={handleClearCustomPath}
            onBrowseBinary={handleBrowseBinary}
            onAcceptEngine={handleAcceptEngine}
            probe={probe}
            probing={probing}
            onProbe={handleProbe}
            onCheckReleases={handleCheckReleases}
            onDownloadRelease={handleDownloadRelease}
            idleMinutes={idleMinutes}
            onIdleMinutesChange={setIdleMinutes}
            autoRestart={autoRestart}
            onAutoRestartChange={setAutoRestart}
            maxRestarts={maxRestarts}
            onMaxRestartsChange={setMaxRestarts}
            requireApiKey={requireApiKey}
            onRequireApiKeyChange={handleRequireApiKeyChange}
            onCopyApiKey={handleCopyApiKey}
            snapshot={snapshot}
            logs={logs}
            logFilePath={logFilePath}
            onRefreshLogs={handleRefreshLogs}
            onClearLogs={handleClearLogs}
            errorMsg={engineError}
            engineKind={engineKind}
            onEngineKindChange={handleEngineKindChange}
            ollamaInfo={ollamaInfo}
            ollamaPort={ollamaPort}
            onOllamaPortChange={setOllamaPort}
            ollamaModel={ollamaModel}
            onOllamaModelChange={setOllamaModel}
            refreshingOllama={refreshingOllama}
            onRefreshOllama={handleRefreshOllama}
            onBrowseOllamaBinary={handleBrowseOllamaBinary}
            onClearOllamaBinary={handleClearOllamaBinary}
          />

          <WebPanelSettingsPanel
            status={webPanelStatus}
            onConfigure={handleConfigureWebPanel}
            onGenerateLink={handleGenerateWebPanelLink}
            onRotateToken={handleRotateWebPanelToken}
            onRefresh={loadWebPanelStatus}
          />

          <SystemSafetyPanel
            safety={safety}
            engineActive={engineActive}
            onSafetyChange={setSafety}
            onRefresh={loadSafety}
            onUpdateSettings={(sw, bat, prio, dry) =>
              backend.desktop.updateSystemSafetySettings(sw, bat, prio, dry)
            }
            onClearDryRunLog={() => backend.desktop.clearDryRunLog()}
          />
        </>
      )}
      </main>

      <footer className="app-footer">
        <div className="app-footer-inner">
          <div className="stack-xs">
            <BrandLogo size={24} suffix={t("brand.desktopTag")} />
            <p className="footer-copy">{t("footer.license")}</p>
          </div>
          <div>
            <h2 className="footer-heading">{t("footer.privacyHeading")}</h2>
            <p className="footer-copy">{t("footer.privacyBody")}</p>
          </div>
        </div>
      </footer>
      </div>

      <AdvancedModeDialog
        open={advancedWarningOpen}
        onCancel={handleCancelAdvancedMode}
        onConfirm={handleConfirmAdvancedMode}
      />

      {backend.kind === "ready" && (
        <FirstRunWizard
          open={wizardOpen}
          hardware={hardware.kind === "ready" ? hardware.data : null}
          hardwareLoading={hardware.kind === "loading"}
          onRefreshHardware={loadHardware}
          selectedEngine={selectedEngine}
          onCheckReleases={handleCheckReleases}
          onDownloadRelease={handleDownloadRelease}
          onAcceptEngine={handleAcceptEngine}
          onBrowseEngineBinary={handleBrowseBinary}
          modelScan={modelScan}
          modelsScanning={modelsScanning}
          onAddModelFolder={handleAddModelFolder}
          sizeRecommendation={sizeRecommendation}
          errorMsg={engineError ?? modelsError}
          onComplete={handleCompleteWizard}
          onSkip={handleCompleteWizard}
          engineKind={engineKind}
          onEngineKindChange={handleEngineKindChange}
          ollamaInfo={ollamaInfo}
          refreshingOllama={refreshingOllama}
          onRefreshOllama={handleRefreshOllama}
          onBrowseOllamaBinary={handleBrowseOllamaBinary}
          onCopyHwProfile={handleCopyHwProfile}
          hwProfileStatus={hwProfileStatus}
        />
      )}
    </div>
  );
}

export default App;
