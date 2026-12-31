import { useCallback, useState, type MutableRefObject } from "react";

import type { DesktopTransport } from "../api";
import type {
  EngineRuntimeSnapshot,
  LifecycleOptions,
  ModelScanResult,
  OptimizationGoal,
  TunerRuntimeSnapshot,
} from "../types/speedia";

interface UseModelsExplorerOptions {
  desktopRef: MutableRefObject<DesktopTransport | null>;
  setModelPath: (path: string) => void;
  setDraftDirty: (dirty: boolean) => void;
  setEngineError: (msg: string | null) => void;
  setTunerSnapshot: (snap: TunerRuntimeSnapshot | null) => void;
  setBusyAction: (busy: boolean) => void;
  setSnapshot: (snap: EngineRuntimeSnapshot | null) => void;
  loadSafety: () => Promise<void>;
  activeGoal: OptimizationGoal;
  activeProfileId: string;
  buildLifecycleOptions: () => LifecycleOptions;
}

export function useModelsExplorer({
  desktopRef,
  setModelPath,
  setDraftDirty,
  setEngineError,
  setTunerSnapshot,
  setBusyAction,
  setSnapshot,
  loadSafety,
  activeGoal,
  activeProfileId,
  buildLifecycleOptions,
}: UseModelsExplorerOptions) {
  const [modelScan, setModelScan] = useState<ModelScanResult | null>(null);
  const [modelsScanning, setModelsScanning] = useState(false);
  const [modelsError, setModelsError] = useState<string | null>(null);

  const loadModels = useCallback(
    async (forceScan = false) => {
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
    },
    [desktopRef],
  );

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

  return {
    modelScan,
    modelsScanning,
    modelsError,
    loadModels,
    handleAddModelFolder,
    handleRemoveModelFolder,
    handleSelectExploredModel,
    handleOptimizeExploredModel,
    handleLaunchExploredModel,
  };
}
