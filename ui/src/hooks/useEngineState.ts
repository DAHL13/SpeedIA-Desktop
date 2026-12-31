import {
  useCallback,
  useMemo,
  useRef,
  useState,
  type MutableRefObject,
} from "react";
import { useTranslation } from "react-i18next";

import type { DesktopTransport } from "../api";
import type {
  DiscoveredEngine,
  EngineConfig,
  EngineKind,
  EngineProbeResult,
  EngineRuntimeSnapshot,
  InstalledEngineEntry,
  LocalRouterBridgeStatus,
  LogEntry,
  OllamaDiscoveryInfo,
  ProfileCatalogResponse,
  ReleaseCatalog,
  SystemSafetySnapshot,
} from "../types/speedia";
import { sanitizeConfigForOllamaLaunch } from "../utils/profiles";

interface UseEngineStateOptions {
  desktopRef: MutableRefObject<DesktopTransport | null>;
  modelPath: string;
  modelPathRef: MutableRefObject<string>;
  setModelPath: (path: string) => void;
  safety: SystemSafetySnapshot | null;
  loadSafety: () => Promise<void>;
  loadHardwareRef: MutableRefObject<() => Promise<void>>;
  loadProfilesRef: MutableRefObject<
    (targetModelPath: string, forceSyncDraft?: boolean) => Promise<void>
  >;
  profilesResponseRef: MutableRefObject<ProfileCatalogResponse | null>;
  activeProfileIdRef: MutableRefObject<string>;
  draftConfigRef: MutableRefObject<EngineConfig>;
}

export function useEngineState({
  desktopRef,
  modelPath,
  modelPathRef,
  setModelPath,
  safety,
  loadSafety,
  loadHardwareRef,
  loadProfilesRef,
  profilesResponseRef,
  activeProfileIdRef,
  draftConfigRef,
}: UseEngineStateOptions) {
  const { t } = useTranslation();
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
  const [routerBridgeRaw, setRouterBridgeRaw] =
    useState<LocalRouterBridgeStatus | null>(null);
  const [routerBridgeBusy, setRouterBridgeBusy] = useState(false);
  const [snapshot, setSnapshot] = useState<EngineRuntimeSnapshot | null>(null);
  const [logs, setLogs] = useState<LogEntry[]>([]);
  const [logFilePath, setLogFilePath] = useState("");
  const [busyAction, setBusyAction] = useState(false);
  const [engineError, setEngineError] = useState<string | null>(null);

  const initialModelAppliedRef = useRef(false);
  const lastEngineRefreshRef = useRef(0);

  const selectedEngine = useMemo(
    () => engines.find((e) => e.id === selectedEngineId) ?? engines[0] ?? null,
    [engines, selectedEngineId],
  );

  const loadEnginesAndStatus = useCallback(async () => {
    const desktop = desktopRef.current;
    if (!desktop) return null;
    try {
      const [listRes, statusRes, logRes, bridgeRes] = await Promise.all([
        desktop.listEngines(),
        desktop.getEngineStatus(),
        desktop.getEngineLogs(null, 300),
        desktop.getLocalRouterBridgeStatus().catch(() => null),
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
      if (bridgeRes) {
        setRouterBridgeRaw(bridgeRes);
      }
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
  }, [desktopRef, modelPathRef, setModelPath]);

  const refreshEnginesIfMissing = useCallback(() => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    if (engines.length > 0 && selectedEngine?.accepted) return;
    const now = Date.now();
    if (now - lastEngineRefreshRef.current < 2000) return;
    lastEngineRefreshRef.current = now;
    void loadEnginesAndStatus();
  }, [desktopRef, engines.length, selectedEngine?.accepted, loadEnginesAndStatus]);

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
      await loadHardwareRef.current();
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
        await loadHardwareRef.current();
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
      await loadHardwareRef.current();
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
      await loadProfilesRef.current(modelPath, false);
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
      await loadHardwareRef.current();
      return entry;
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
      return null;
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

  const routerBridgeStatus = useMemo<LocalRouterBridgeStatus | null>(() => {
    if (!routerBridgeRaw) return null;
    if (snapshot?.router_bridge_active !== undefined) {
      return {
        ...routerBridgeRaw,
        session_file_active: snapshot.router_bridge_active,
      };
    }
    return routerBridgeRaw;
  }, [routerBridgeRaw, snapshot?.router_bridge_active]);

  const handleToggleRouterBridge = async (enabled: boolean) => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    setRouterBridgeBusy(true);
    setEngineError(null);
    try {
      const updated = await desktop.setLocalRouterBridge(enabled);
      setRouterBridgeRaw(updated);
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    } finally {
      setRouterBridgeBusy(false);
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
      allow_local_router_bridge: routerBridgeRaw?.enabled ?? false,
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
        const baseProfile = profilesResponseRef.current?.profiles.find(
          (p) => p.profile.id === activeProfileIdRef.current,
        )?.profile.config;
        const baseCfg = useDraftOverride
          ? draftConfigRef.current
          : (baseProfile ?? draftConfigRef.current);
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
        activeProfileIdRef.current,
        modelPath.trim(),
        useDraftOverride
          ? { ...draftConfigRef.current, model_path: modelPath.trim() }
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

  return {
    engines,
    selectedEngine,
    engineKind,
    ollamaInfo,
    ollamaPort,
    setOllamaPort,
    ollamaModel,
    setOllamaModel,
    refreshingOllama,
    customPathInput,
    probe,
    probing,
    idleMinutes,
    setIdleMinutes,
    autoRestart,
    setAutoRestart,
    maxRestarts,
    setMaxRestarts,
    requireApiKey,
    routerBridgeStatus,
    routerBridgeBusy,
    snapshot,
    setSnapshot,
    logs,
    setLogs,
    logFilePath,
    busyAction,
    setBusyAction,
    engineError,
    setEngineError,
    loadEnginesAndStatus,
    refreshEnginesIfMissing,
    buildLifecycleOptions,
    handleSelectEngine,
    handleEngineKindChange,
    handleRefreshOllama,
    handleBrowseOllamaBinary,
    handleClearOllamaBinary,
    handleClearCustomPath,
    handleBrowseBinary,
    handleAcceptEngine,
    handleProbe,
    handleCheckReleases,
    handleDownloadRelease,
    handleRequireApiKeyChange,
    handleCopyApiKey,
    handleToggleRouterBridge,
    handleLaunch,
    handleStop,
    handleRestart,
    handleRefreshLogs,
    handleClearLogs,
  };
}
