import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type MutableRefObject,
} from "react";

import type { DesktopTransport } from "../api";
import type { HardwareState } from "../components/HardwareCard";
import { CONTEXT_OPTIONS, type PlannerState } from "../components/PlannerCard";
import type { KvCacheType, ModelSizeRecommendation } from "../types/speedia";

interface UseHardwareAndPlannerOptions {
  backendReady: boolean;
  desktopRef: MutableRefObject<DesktopTransport | null>;
  modelPath: string;
  setModelPath: (nextPath: string) => void;
  setDraftDirty: (dirty: boolean) => void;
  refreshEnginesIfMissing: () => void;
}

export function useHardwareAndPlanner({
  backendReady,
  desktopRef,
  modelPath,
  setModelPath,
  setDraftDirty,
  refreshEnginesIfMissing,
}: UseHardwareAndPlannerOptions) {
  const [hardware, setHardware] = useState<HardwareState>({ kind: "loading" });
  const [sizeRecommendation, setSizeRecommendation] =
    useState<ModelSizeRecommendation | null>(null);
  const [ctxOption, setCtxOption] = useState<string>("auto");
  const [kvType, setKvType] = useState<KvCacheType>("f16");
  const [planner, setPlanner] = useState<PlannerState>({ kind: "idle" });
  const [hwProfileStatus, setHwProfileStatus] = useState<
    "idle" | "copied" | "failed"
  >("idle");
  const hwProfileTimerRef = useRef<number | null>(null);
  const planSeqRef = useRef(0);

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
  }, [desktopRef]);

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
  }, [desktopRef]);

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
    [desktopRef, refreshEnginesIfMissing],
  );

  useEffect(() => {
    if (!backendReady || !modelPath.trim()) return;
    const timer = window.setTimeout(() => {
      void runPlan(modelPath, ctxOption, kvType);
    }, 250);
    return () => window.clearTimeout(timer);
  }, [backendReady, modelPath, ctxOption, kvType, runPlan]);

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

  const handleFormSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    void runPlan(modelPath, ctxOption, kvType);
  };

  return {
    hardware,
    setHardware,
    sizeRecommendation,
    ctxOption,
    setCtxOption,
    kvType,
    setKvType,
    planner,
    hwProfileStatus,
    loadHardware,
    runPlan,
    handleCopyHwProfile,
    handleBrowseModel,
    handleFormSubmit,
  };
}
