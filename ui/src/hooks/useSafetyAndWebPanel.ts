import { useCallback, useState, type MutableRefObject } from "react";

import type { DesktopTransport, WebPanelStatusSnapshot } from "../api";
import type { SystemSafetySnapshot } from "../types/speedia";

interface UseSafetyAndWebPanelOptions {
  desktopRef: MutableRefObject<DesktopTransport | null>;
  setEngineError: (msg: string | null) => void;
}

export function useSafetyAndWebPanel({
  desktopRef,
  setEngineError,
}: UseSafetyAndWebPanelOptions) {
  const [safety, setSafety] = useState<SystemSafetySnapshot | null>(null);
  const [trayStartNote, setTrayStartNote] = useState(false);
  const [quarantineNotices, setQuarantineNotices] = useState<string[]>([]);
  const [dirWarningsDismissed, setDirWarningsDismissed] = useState(false);
  const [webPanelStatus, setWebPanelStatus] =
    useState<WebPanelStatusSnapshot | null>(null);
  const [wizardOpen, setWizardOpen] = useState(false);

  const loadSafety = useCallback(async () => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    try {
      const snap = await desktop.getSystemSafetyStatus();
      setSafety(snap);
    } catch {
      // Ignore outside Tauri runtime.
    }
  }, [desktopRef]);

  const loadWebPanelStatus = useCallback(async () => {
    const desktop = desktopRef.current;
    if (!desktop) return;
    try {
      const snap = await desktop.getWebPanelStatus();
      setWebPanelStatus(snap);
    } catch {
      // Ignore outside Tauri runtime.
    }
  }, [desktopRef]);

  const handleCompleteWizard = useCallback(async () => {
    setWizardOpen(false);
    try {
      await desktopRef.current?.setOnboardingCompleted(true);
    } catch {
      // Ignore outside Tauri runtime.
    }
  }, [desktopRef]);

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

  return {
    safety,
    setSafety,
    trayStartNote,
    setTrayStartNote,
    quarantineNotices,
    setQuarantineNotices,
    dirWarningsDismissed,
    setDirWarningsDismissed,
    webPanelStatus,
    wizardOpen,
    setWizardOpen,
    loadSafety,
    loadWebPanelStatus,
    handleCompleteWizard,
    handleConfigureWebPanel,
    handleGenerateWebPanelLink,
    handleRotateWebPanelToken,
    handleOpenWebPanelChat,
    handleDismissRecovery,
    handleDismissQuarantine,
  };
}
