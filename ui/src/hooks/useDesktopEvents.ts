import {
  useEffect,
  useState,
  type Dispatch,
  type MutableRefObject,
  type SetStateAction,
} from "react";

import type { DesktopTransport } from "../api";
import type {
  EngineRuntimeSnapshot,
  LogEntry,
  ProfileChangedEvent,
  SystemSafetySnapshot,
  TelemetrySample,
  TelemetrySnapshot,
  TunerRuntimeSnapshot,
} from "../types/speedia";
import { appendTelemetrySample } from "../utils/telemetry";

interface UseDesktopEventsOptions {
  desktop: DesktopTransport | null;
  modelPathRef: MutableRefObject<string>;
  refreshEnginesIfMissing: () => void;
  setSafety: (snap: SystemSafetySnapshot) => void;
  setTrayStartNote: (val: boolean) => void;
  setSnapshot: (snap: EngineRuntimeSnapshot) => void;
  setLogs: Dispatch<SetStateAction<LogEntry[]>>;
  setActiveProfileId: (id: string) => void;
  setDraftDirty: (dirty: boolean) => void;
  setTunerSnapshot: (snap: TunerRuntimeSnapshot) => void;
  setQuarantineNotices: (notices: string[]) => void;
  loadProfiles: (targetModelPath: string, forceSyncDraft?: boolean) => Promise<void>;
  loadModels: (forceScan?: boolean) => Promise<unknown>;
}

export function useDesktopEvents({
  desktop,
  modelPathRef,
  refreshEnginesIfMissing,
  setSafety,
  setTrayStartNote,
  setSnapshot,
  setLogs,
  setActiveProfileId,
  setDraftDirty,
  setTunerSnapshot,
  setQuarantineNotices,
  loadProfiles,
  loadModels,
}: UseDesktopEventsOptions) {
  const [telemetryPanelOpen, setTelemetryPanelOpen] = useState(false);
  const [documentHidden, setDocumentHidden] = useState(
    () => typeof document !== "undefined" && document.hidden,
  );
  const [telemetrySnapshot, setTelemetrySnapshot] =
    useState<TelemetrySnapshot | null>(null);
  const [telemetrySamples, setTelemetrySamples] = useState<TelemetrySample[]>(
    [],
  );

  useEffect(() => {
    if (!desktop) return;
    const handleFocus = () => {
      refreshEnginesIfMissing();
    };
    window.addEventListener("focus", handleFocus);
    return () => window.removeEventListener("focus", handleFocus);
  }, [desktop, refreshEnginesIfMissing]);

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
    desktop !== null && telemetryPanelOpen && !documentHidden;

  useEffect(() => {
    if (!effectiveTelemetryVisible || !desktop) {
      return;
    }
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
  }, [effectiveTelemetryVisible, desktop]);

  useEffect(() => {
    if (!desktop) return;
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
      desktop.listen<SystemSafetySnapshot>(
        "system://safety-updated",
        (payload) => {
          setSafety(payload);
        },
      ),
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
      desktop.listen<ProfileChangedEvent>(
        "profiles://active-changed",
        (payload) => {
          setActiveProfileId(payload.active_profile_id);
          setDraftDirty(false);
          void loadProfiles(modelPathRef.current, true);
        },
      ),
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
  }, [
    desktop,
    modelPathRef,
    setSafety,
    setTrayStartNote,
    setSnapshot,
    setLogs,
    setActiveProfileId,
    setDraftDirty,
    setTunerSnapshot,
    setQuarantineNotices,
    loadProfiles,
    loadModels,
  ]);

  return {
    telemetryPanelOpen,
    setTelemetryPanelOpen,
    telemetrySnapshot,
    telemetrySamples,
  };
}
