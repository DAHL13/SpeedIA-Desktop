import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type MutableRefObject,
} from "react";

import type { DesktopTransport } from "../api";
import type { HardwareState } from "../components/HardwareCard";
import type {
  CommandPreviewResponse,
  DiscoveredEngine,
  EngineConfig,
  EngineKind,
  OptimizationGoal,
  ParamCatalog,
  ProfileCatalogResponse,
  TunerRuntimeSnapshot,
  TunerStartOptions,
} from "../types/speedia";
import { sanitizeConfigForOllamaLaunch } from "../utils/profiles";

export const EMPTY_CONFIG: EngineConfig = {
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

interface UseProfilesAndTunerOptions {
  backendReady: boolean;
  desktopRef: MutableRefObject<DesktopTransport | null>;
  modelPath: string;
  engineKind: EngineKind;
  ollamaPort: string;
  ollamaModel: string;
  idleMinutes: string;
  selectedEngine: DiscoveredEngine | null;
  setHardware: (state: HardwareState) => void;
  setEngineError: (msg: string | null) => void;
  loadModelsRef: MutableRefObject<(forceScan?: boolean) => Promise<unknown>>;
}

export function useProfilesAndTuner({
  backendReady,
  desktopRef,
  modelPath,
  engineKind,
  ollamaPort,
  ollamaModel,
  idleMinutes,
  selectedEngine,
  setHardware,
  setEngineError,
  loadModelsRef,
}: UseProfilesAndTunerOptions) {
  const [paramCatalog, setParamCatalog] = useState<ParamCatalog | null>(null);
  const [profilesResponse, setProfilesResponse] =
    useState<ProfileCatalogResponse | null>(null);
  const [activeProfileId, setActiveProfileId] = useState("builtin:fast");
  const [draftConfig, setDraftConfig] = useState<EngineConfig>(EMPTY_CONFIG);
  const [draftDirty, setDraftDirty] = useState(false);
  const [preview, setPreview] = useState<CommandPreviewResponse | null>(null);
  const [tunerSnapshot, setTunerSnapshot] =
    useState<TunerRuntimeSnapshot | null>(null);

  const draftDirtyRef = useRef(draftDirty);
  draftDirtyRef.current = draftDirty;
  const profilesSeqRef = useRef(0);
  const tunerSeqRef = useRef(0);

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
    [desktopRef, setEngineError, setHardware],
  );

  const loadTunerStatus = useCallback(
    async (targetModelPath: string) => {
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
    },
    [desktopRef],
  );

  useEffect(() => {
    if (!backendReady) return;
    const timer = window.setTimeout(() => {
      void loadProfiles(modelPath, false);
      void loadTunerStatus(modelPath);
    }, 250);
    return () => window.clearTimeout(timer);
  }, [
    backendReady,
    modelPath,
    selectedEngine?.id,
    selectedEngine?.accepted,
    loadProfiles,
    loadTunerStatus,
  ]);

  useEffect(() => {
    const desktop = desktopRef.current;
    if (!backendReady || !desktop) return;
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
    backendReady,
    desktopRef,
    engineKind,
    ollamaPort,
    ollamaModel,
    idleMinutes,
    selectedEngine?.id,
    selectedEngine?.accepted,
    draftConfig,
    modelPath,
  ]);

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
      await loadModelsRef.current(false);
    } catch (err) {
      setEngineError(err instanceof Error ? err.message : String(err));
    }
  };

  return {
    paramCatalog,
    setParamCatalog,
    profilesResponse,
    activeProfileId,
    setActiveProfileId,
    draftConfig,
    setDraftConfig,
    draftDirty,
    setDraftDirty,
    preview,
    tunerSnapshot,
    setTunerSnapshot,
    activeGoal,
    loadProfiles,
    loadTunerStatus,
    handleSelectProfile,
    handleResetToProfile,
    handleSaveCustomProfile,
    handleDeleteCustomProfile,
    handleExportProfile,
    handleImportProfile,
    handleStartOptimize,
    handleCancelOptimize,
    handleDiscardCheckpoint,
    handleClearBenchCache,
  };
}
