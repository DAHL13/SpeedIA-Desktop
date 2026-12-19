import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useTranslation } from "react-i18next";

import "./App.css";
import { AdvancedParamsPanel } from "./components/AdvancedParamsPanel";
import { DirectoryPermissionsBanner } from "./components/DirectoryPermissionsBanner";
import { EnginePanel } from "./components/EnginePanel";
import { ModelExplorerPanel } from "./components/ModelExplorerPanel";
import { SimpleModePanel } from "./components/SimpleModePanel";
import { SystemSafetyPanel } from "./components/SystemSafetyPanel";
import { TelemetryPanel } from "./components/TelemetryPanel";
import { TunerPanel } from "./components/TunerPanel";
import { SUPPORTED_LANGUAGES, type SupportedLanguage } from "./i18n";
import type {
  AppInfo,
  CommandPreviewResponse,
  Detected,
  DiscoveredEngine,
  EngineConfig,
  EngineListResponse,
  EngineProbeResult,
  EngineRuntimeSnapshot,
  FitStatus,
  HardwareFingerprint,
  InstalledEngineEntry,
  KvCacheType,
  LogEntry,
  LogSnapshot,
  ModelScanResult,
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
  formatRestoredActionSummary,
} from "./utils/localize";
import { getActiveModifiedPowerPlan } from "./utils/safety";
import { appendTelemetrySample } from "./utils/telemetry";

type AppMode = "simple" | "advanced";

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
  const [modelPath, setModelPath] = useState("");
  const [ctxOption, setCtxOption] = useState<string>("auto");
  const [kvType, setKvType] = useState<KvCacheType>("f16");
  const [planner, setPlanner] = useState<PlannerState>({ kind: "idle" });
  const [safety, setSafety] = useState<SystemSafetySnapshot | null>(null);
  const [trayStartNote, setTrayStartNote] = useState(false);
  const [quarantineNotices, setQuarantineNotices] = useState<string[]>([]);
  const [dirWarningsDismissed, setDirWarningsDismissed] = useState(false);

  const [engines, setEngines] = useState<DiscoveredEngine[]>([]);
  const [selectedEngineId, setSelectedEngineId] = useState("");
  const [customPathInput, setCustomPathInput] = useState("");
  const [probe, setProbe] = useState<EngineProbeResult | null>(null);
  const [probing, setProbing] = useState(false);
  const [idleMinutes, setIdleMinutes] = useState("0");
  const [autoRestart, setAutoRestart] = useState(false);
  const [maxRestarts, setMaxRestarts] = useState("2");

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

  const initialModelAppliedRef = useRef(false);
  const modelPathRef = useRef(modelPath);
  modelPathRef.current = modelPath;

  const currentLang: SupportedLanguage =
    i18n.resolvedLanguage === "es" ? "es" : "en";

  useEffect(() => {
    document.documentElement.lang = currentLang;
    document.title = `${t("app.title")} — ${t("app.subtitle")}`;
  }, [currentLang, t]);

  const selectedEngine = useMemo(
    () => engines.find((e) => e.id === selectedEngineId) ?? engines[0] ?? null,
    [engines, selectedEngineId],
  );

  const loadSafety = useCallback(async () => {
    try {
      const snap = await invoke<SystemSafetySnapshot>(
        "get_system_safety_status",
      );
      setSafety(snap);
    } catch {
      // Ignore outside Tauri runtime.
    }
  }, []);

  const loadModels = useCallback(async (forceScan = false) => {
    setModelsScanning(true);
    setModelsError(null);
    try {
      const res = await invoke<ModelScanResult>(
        forceScan ? "scan_models" : "list_models",
      );
      setModelScan(res);
    } catch (err) {
      setModelsError(err instanceof Error ? err.message : String(err));
    } finally {
      setModelsScanning(false);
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

  const loadEnginesAndStatus = useCallback(async () => {
    try {
      const [listRes, statusRes, logRes] = await Promise.all([
        invoke<EngineListResponse>("list_engines"),
        invoke<EngineRuntimeSnapshot>("get_engine_status"),
        invoke<LogSnapshot>("get_engine_logs", { sinceSeq: null, limit: 300 }),
      ]);
      setEngines(listRes.engines);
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
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    }
  }, []);

  const loadProfiles = useCallback(
    async (targetModelPath: string, forceSyncDraft = false) => {
      try {
        const res = await invoke<ProfileCatalogResponse>("list_profiles", {
          modelPath: targetModelPath.trim() ? targetModelPath.trim() : null,
        });
        setProfilesResponse(res);
        setActiveProfileId(res.active_profile_id);
        setHardware({ kind: "ready", data: res.hardware });
        const matched =
          res.profiles.find((p) => p.profile.id === res.active_profile_id) ??
          res.profiles[0];
        if (matched && (forceSyncDraft || !draftDirty)) {
          setDraftConfig({
            ...matched.profile.config,
            model_path: targetModelPath.trim() || "model.gguf",
          });
          setDraftDirty(false);
        }
      } catch (err) {
        setEngineError(err instanceof Error ? err.message : String(err));
      }
    },
    [draftDirty],
  );

  const runPlan = useCallback(
    async (
      pathToPlan: string,
      selectedCtx: string,
      selectedKv: KvCacheType,
    ) => {
      const trimmed = pathToPlan.trim();
      if (!trimmed) {
        return;
      }
      const targetCtx =
        CONTEXT_OPTIONS.find((opt) => opt.value === selectedCtx)?.tokens ??
        null;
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

  useEffect(() => {
    let cancelled = false;

    invoke<AppInfo>("get_app_info")
      .then((info) => {
        if (!cancelled) {
          setBackend({ kind: "ready", info });
          void loadHardware();
          void loadSafety();
          void loadEnginesAndStatus();
          void loadModels(false);
          void invoke<ParamCatalog>("get_param_catalog")
            .then((cat) => {
              if (!cancelled) setParamCatalog(cat);
            })
            .catch(() => {});
          void invoke("set_ui_language", { lang: currentLang }).catch(() => {});
          void invoke<string[]>("get_quarantine_notices")
            .then((notices) => {
              if (!cancelled && notices.length > 0) {
                setQuarantineNotices(notices);
              }
            })
            .catch(() => {});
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
  }, [loadHardware, loadSafety, loadEnginesAndStatus, loadModels, currentLang]);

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
    if (!effectiveTelemetryVisible) {
      return;
    }
    let cancelled = false;
    let unlistenTelemetry: (() => void) | undefined;

    void invoke<TelemetrySnapshot>("set_telemetry_panel_visible", {
      visible: true,
    })
      .then((snap) => {
        if (!cancelled) {
          setTelemetrySnapshot(snap);
          setTelemetrySamples(snap.history.slice(-300));
        }
      })
      .catch(() => {});

    void listen<TelemetrySample>("telemetry://sample", (event) => {
      if (!cancelled) {
        setTelemetrySamples((prev) =>
          appendTelemetrySample(prev, event.payload, 300),
        );
      }
    }).then((fn) => {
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
      void invoke("set_telemetry_panel_visible", { visible: false }).catch(
        () => {},
      );
    };
  }, [effectiveTelemetryVisible]);

  const loadTunerStatus = useCallback(async (targetModelPath: string) => {
    try {
      const res = await invoke<TunerRuntimeSnapshot>("get_tuner_status", {
        modelPath: targetModelPath.trim() ? targetModelPath.trim() : null,
      });
      setTunerSnapshot(res);
    } catch {
      // Ignore outside Tauri runtime.
    }
  }, []);

  useEffect(() => {
    if (backend.kind !== "ready") return;
    void loadProfiles(modelPath, false);
    void loadTunerStatus(modelPath);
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
    void runPlan(modelPath, ctxOption, kvType);
  }, [backend.kind, modelPath, ctxOption, kvType, runPlan]);

  useEffect(() => {
    if (backend.kind !== "ready") return;
    const effectiveConfig: EngineConfig = {
      ...draftConfig,
      model_path: modelPath.trim() || draftConfig.model_path || "model.gguf",
    };
    let cancelled = false;
    invoke<CommandPreviewResponse>("preview_engine_command", {
      config: effectiveConfig,
    })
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
    return () => {
      cancelled = true;
    };
  }, [
    backend.kind,
    selectedEngine?.id,
    selectedEngine?.accepted,
    draftConfig,
    modelPath,
  ]);

  useEffect(() => {
    let unlistenSafety: (() => void) | undefined;
    let unlistenTrayStart: (() => void) | undefined;
    let unlistenStatus: (() => void) | undefined;
    let unlistenLog: (() => void) | undefined;
    let unlistenProfile: (() => void) | undefined;
    let unlistenTunerProgress: (() => void) | undefined;
    let unlistenTunerFinished: (() => void) | undefined;
    let unlistenQuarantine: (() => void) | undefined;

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

    void listen<EngineRuntimeSnapshot>("engine://status", (event) => {
      setSnapshot(event.payload);
    }).then((fn) => {
      unlistenStatus = fn;
    });

    void listen<LogEntry>("engine://log", (event) => {
      setLogs((prev) => {
        const next = [...prev, event.payload];
        return next.length > 1000 ? next.slice(next.length - 1000) : next;
      });
    }).then((fn) => {
      unlistenLog = fn;
    });

    void listen<ProfileChangedEvent>("profiles://active-changed", (event) => {
      setActiveProfileId(event.payload.active_profile_id);
      setDraftDirty(false);
      void loadProfiles(modelPathRef.current, true);
    }).then((fn) => {
      unlistenProfile = fn;
    });

    void listen<TunerRuntimeSnapshot>("tuner://progress", (event) => {
      setTunerSnapshot(event.payload);
    }).then((fn) => {
      unlistenTunerProgress = fn;
    });

    void listen<TunerRuntimeSnapshot>("tuner://finished", (event) => {
      setTunerSnapshot(event.payload);
      if (event.payload.state === "completed") {
        void loadProfiles(modelPathRef.current, true);
        void loadModels(false);
      }
    }).then((fn) => {
      unlistenTunerFinished = fn;
    });

    void listen<string[]>("state://quarantined", (event) => {
      setQuarantineNotices(event.payload);
    }).then((fn) => {
      unlistenQuarantine = fn;
    });

    return () => {
      if (unlistenSafety) unlistenSafety();
      if (unlistenTrayStart) unlistenTrayStart();
      if (unlistenStatus) unlistenStatus();
      if (unlistenLog) unlistenLog();
      if (unlistenProfile) unlistenProfile();
      if (unlistenTunerProgress) unlistenTunerProgress();
      if (unlistenTunerFinished) unlistenTunerFinished();
      if (unlistenQuarantine) unlistenQuarantine();
    };
  }, [loadProfiles, loadModels]);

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

  const handleDismissQuarantine = async () => {
    setQuarantineNotices([]);
    try {
      await invoke("dismiss_quarantine_notices");
    } catch {
      // Ignore outside Tauri runtime.
    }
  };

  const handleBrowseModel = async () => {
    try {
      const selected = await invoke<string | null>("pick_model_file");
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
    setSelectedEngineId(id);
    setProbe(null);
    setEngineError(null);
    try {
      const res = await invoke<EngineListResponse>("select_engine", {
        selectedId: id,
      });
      setEngines(res.engines);
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleClearCustomPath = async () => {
    setEngineError(null);
    try {
      const res = await invoke<EngineListResponse>("clear_custom_engine_path");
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
    setEngineError(null);
    try {
      const res = await invoke<EngineListResponse | null>(
        "pick_custom_engine_binary",
      );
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
    setEngineError(null);
    try {
      await invoke<InstalledEngineEntry>("accept_managed_engine", { id });
      await loadEnginesAndStatus();
      await loadHardware();
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleProbe = async () => {
    setProbing(true);
    setEngineError(null);
    try {
      const res = await invoke<EngineProbeResult>("probe_engine");
      setProbe(res);
      await loadProfiles(modelPath, false);
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    } finally {
      setProbing(false);
    }
  };

  const handleCheckReleases = async (): Promise<ReleaseCatalog | null> => {
    setEngineError(null);
    try {
      return await invoke<ReleaseCatalog>("fetch_llama_releases");
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
      return null;
    }
  };

  const handleDownloadRelease = async (
    catalog: ReleaseCatalog,
    assetName: string,
  ): Promise<InstalledEngineEntry | null> => {
    setEngineError(null);
    try {
      const entry = await invoke<InstalledEngineEntry>(
        "download_llama_release",
        {
          tag: catalog.tag,
          assetName,
        },
      );
      await loadEnginesAndStatus();
      await loadHardware();
      return entry;
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
      return null;
    }
  };

  const handleSelectProfile = async (profileId: string) => {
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
      const res = await invoke<ProfileCatalogResponse>("set_active_profile", {
        profileId,
        applyToRunning: false,
      });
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
    setEngineError(null);
    try {
      const res = await invoke<ProfileCatalogResponse>("save_custom_profile", {
        id,
        name,
        goal,
        description,
        config,
      });
      setProfilesResponse(res);
      setActiveProfileId(res.active_profile_id);
      setDraftDirty(false);
      await loadProfiles(modelPath, true);
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleDeleteCustomProfile = async (profileId: string) => {
    setEngineError(null);
    try {
      const res = await invoke<ProfileCatalogResponse>(
        "delete_custom_profile",
        { profileId },
      );
      setProfilesResponse(res);
      setActiveProfileId(res.active_profile_id);
      setDraftDirty(false);
      await loadProfiles(modelPath, true);
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleExportProfile = async (profileId: string) => {
    setEngineError(null);
    try {
      await invoke<string | null>("export_profile_json", {
        profileId,
        modelPath: modelPath.trim() ? modelPath.trim() : null,
      });
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleImportProfile = async () => {
    setEngineError(null);
    try {
      const imported = await invoke<ProfileCatalogResponse | null>(
        "import_profile_json",
      );
      if (!imported) return;
      setDraftDirty(false);
      await loadProfiles(modelPath, true);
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
    if (!modelPath.trim()) {
      setEngineError(t("engine.errors.modelRequired"));
      return;
    }
    setBusyAction(true);
    setEngineError(null);
    try {
      const snap = await invoke<EngineRuntimeSnapshot>("launch_with_profile", {
        profileId: activeProfileId,
        modelPath: modelPath.trim(),
        configOverride: useDraftOverride
          ? { ...draftConfig, model_path: modelPath.trim() }
          : null,
        options: buildLifecycleOptions(),
      });
      setSnapshot(snap);
      await loadSafety();
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyAction(false);
    }
  };

  const handleStop = async () => {
    setBusyAction(true);
    setEngineError(null);
    try {
      const snap = await invoke<EngineRuntimeSnapshot>("stop_engine");
      setSnapshot(snap);
      await loadSafety();
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyAction(false);
    }
  };

  const handleRestart = async () => {
    setBusyAction(true);
    setEngineError(null);
    try {
      const snap = await invoke<EngineRuntimeSnapshot>("restart_engine");
      setSnapshot(snap);
      await loadSafety();
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyAction(false);
    }
  };

  const handleRefreshLogs = async () => {
    try {
      const res = await invoke<LogSnapshot>("get_engine_logs", {
        sinceSeq: null,
        limit: 300,
      });
      setLogs(res.lines);
      setLogFilePath(res.log_file_path);
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleClearLogs = async () => {
    try {
      await invoke("clear_engine_logs");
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
    setEngineError(null);
    try {
      const snap = await invoke<TunerRuntimeSnapshot>("start_autotune", {
        modelPath: modelPath.trim(),
        goal: activeGoal,
        options,
      });
      setTunerSnapshot(snap);
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleCancelOptimize = async () => {
    try {
      const snap = await invoke<TunerRuntimeSnapshot>("cancel_autotune");
      setTunerSnapshot(snap);
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleDiscardCheckpoint = async () => {
    try {
      const snap = await invoke<TunerRuntimeSnapshot>(
        "clear_tuner_checkpoint",
      );
      setTunerSnapshot(snap);
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleClearBenchCache = async () => {
    try {
      const snap = await invoke<TunerRuntimeSnapshot>("clear_bench_cache");
      setTunerSnapshot(snap);
      await loadProfiles(modelPath, true);
      await loadModels(false);
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleAddModelFolder = async () => {
    setModelsScanning(true);
    setModelsError(null);
    try {
      const res = await invoke<ModelScanResult | null>("add_model_folder");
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
    setModelsScanning(true);
    setModelsError(null);
    try {
      const res = await invoke<ModelScanResult>("remove_model_folder", {
        folder,
      });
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
    setModelPath(path);
    setDraftDirty(false);
    setEngineError(null);
    try {
      const snap = await invoke<TunerRuntimeSnapshot>("start_autotune", {
        modelPath: path.trim(),
        goal: activeGoal,
        options: {},
      });
      setTunerSnapshot(snap);
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleLaunchExploredModel = async (path: string) => {
    setModelPath(path);
    setDraftDirty(false);
    setBusyAction(true);
    setEngineError(null);
    try {
      const snap = await invoke<EngineRuntimeSnapshot>("launch_with_profile", {
        profileId: activeProfileId,
        modelPath: path.trim(),
        configOverride: null,
        options: buildLifecycleOptions(),
      });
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

  return (
    <main className="app-shell">
      <header className="app-header">
        <div>
          <h1 className="app-title">{t("app.title")}</h1>
          <p className="app-subtitle">{t("app.subtitle")}</p>
        </div>

        <div className="header-controls">
          <div
            className="lang-switcher"
            role="group"
            aria-label={t("mode.label")}
          >
            <button
              type="button"
              className={mode === "simple" ? "lang-btn active" : "lang-btn"}
              aria-pressed={mode === "simple"}
              onClick={() => setMode("simple")}
            >
              {t("mode.simple")}
            </button>
            <button
              type="button"
              className={mode === "advanced" ? "lang-btn active" : "lang-btn"}
              aria-pressed={mode === "advanced"}
              onClick={() => setMode("advanced")}
            >
              {t("mode.advanced")}
            </button>
          </div>

          <div
            className="lang-switcher"
            role="group"
            aria-label={t("language.label")}
          >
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
        </div>
      </header>

      {(engineActive || modifiedPowerPlan !== null) && (
        <section className="active-session-banner" role="status">
          <div className="recovery-banner-header">
            <div className="badge-row">
              {engineActive && (
                <span className="badge badge-ok">
                  {activeEndpoint
                    ? t("safety.activeBannerEngineEndpoint", {
                        endpoint: sanitizeDisplayText(activeEndpoint),
                      })
                    : t("safety.activeBannerEngineActive")}
                </span>
              )}
              {modifiedPowerPlan !== null && (
                <span className="badge badge-warn">
                  {t("safety.activeBannerPowerModifiedBadge", {
                    plan: sanitizeDisplayText(modifiedPowerPlan.appliedName),
                  })}
                </span>
              )}
            </div>
            {engineActive && (
              <button
                type="button"
                className="btn btn-secondary"
                onClick={() => void handleStop()}
              >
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
              <strong>
                {safety.last_recovery.journal_error
                  ? t("recovery.corruptTitle")
                  : t("recovery.title")}
              </strong>
              <button
                type="button"
                className="btn btn-secondary"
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
          <p className="card-muted">{t("status.loading")}</p>
        </section>
      )}

      {backend.kind === "preview" && (
        <section className="card">
          <p className="card-muted">{t("status.previewOnly")}</p>
        </section>
      )}

      {backend.kind === "ready" && (
        <>
          <ModelExplorerPanel
            scanResult={modelScan}
            scanning={modelsScanning}
            errorMsg={modelsError}
            selectedModelPath={modelPath}
            busyAction={busyAction}
            tunerRunning={tunerSnapshot?.state === "running"}
            onAddFolder={handleAddModelFolder}
            onRemoveFolder={handleRemoveModelFolder}
            onRescan={() => loadModels(true)}
            onSelectModel={handleSelectExploredModel}
            onOptimizeModel={handleOptimizeExploredModel}
            onLaunchModel={handleLaunchExploredModel}
          />

          <TelemetryPanel
            visible={telemetryPanelOpen}
            onToggleVisible={() => setTelemetryPanelOpen((prev) => !prev)}
            engineActive={engineActive}
            snapshot={telemetrySnapshot}
            samples={telemetrySamples}
          />
        </>
      )}

      {backend.kind === "ready" && mode === "simple" && (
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
          onSwitchToAdvanced={() => setMode("advanced")}
          tunerSnapshot={tunerSnapshot}
          onStartOptimize={handleStartOptimize}
          onCancelOptimize={handleCancelOptimize}
          onDiscardCheckpoint={handleDiscardCheckpoint}
          onClearBenchCache={handleClearBenchCache}
        />
      )}

      {backend.kind === "ready" && mode === "advanced" && (
        <>
          <section className="card" aria-labelledby="status-heading">
            <h2 id="status-heading" className="card-title">
              {t("status.heading")}
            </h2>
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
                      backend.info.platform_supported
                        ? "badge badge-ok"
                        : "badge badge-warn"
                    }
                  >
                    {backend.info.platform_supported
                      ? t("status.supported")
                      : t("status.unsupported")}
                  </span>
                </dd>
              </div>
            </dl>
          </section>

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
                    <option value="f16">f16</option>
                    <option value="q8_0">q8_0</option>
                    <option value="q4_0">q4_0</option>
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
                {t("planner.error")} {planner.message}
              </p>
            )}

            {planner.kind === "ready" && (
              <div className="stack-md plan-results">
                <div className="verdict-banner">
                  <div>
                    <span
                      className={verdictBadgeClass(planner.data.plan.status)}
                    >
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
                                · VRAM:{" "}
                                {formatBytes(alt.estimated_vram_required_bytes)}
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
            hasAcceptedEngine={Boolean(selectedEngine?.accepted)}
            modelPath={modelPath}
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
            snapshot={snapshot}
            logs={logs}
            logFilePath={logFilePath}
            onRefreshLogs={handleRefreshLogs}
            onClearLogs={handleClearLogs}
            errorMsg={engineError}
          />

          <SystemSafetyPanel
            safety={safety}
            engineActive={engineActive}
            onSafetyChange={setSafety}
            onRefresh={loadSafety}
          />
        </>
      )}
    </main>
  );
}

export default App;
