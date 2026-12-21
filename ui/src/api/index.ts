import { createTauriTransport } from "./tauriTransport";
import type { DetectedTransport, WebSessionResponse } from "./types";
import { createWebPanelTransport } from "./webTransport";

export * from "./types";
export { createTauriTransport } from "./tauriTransport";
export { createWebPanelTransport } from "./webTransport";

function hasTauriRuntime(): boolean {
  return (
    typeof window !== "undefined" &&
    ("__TAURI_INTERNALS__" in window || "__TAURI__" in window)
  );
}

/**
 * Detects whether the UI is running inside the Tauri desktop app, served by the
 * authenticated loopback web panel (`127.0.0.1`), or opened in standalone preview mode.
 */
export async function detectSpeediaTransport(): Promise<DetectedTransport> {
  if (hasTauriRuntime()) {
    try {
      const desktop = createTauriTransport();
      const appInfo = await desktop.getAppInfo();
      return { kind: "tauri", desktop, appInfo };
    } catch {
      // Fall through to HTTP check if Tauri invoke fails.
    }
  } else {
    // Also try Tauri invoke in test environments that mock @tauri-apps/api.
    try {
      const desktop = createTauriTransport();
      const appInfo = await desktop.getAppInfo();
      return { kind: "tauri", desktop, appInfo };
    } catch {
      // Not running inside Tauri; probe local web panel session endpoint.
    }
  }

  try {
    const resp = await fetch("/api/session", {
      credentials: "same-origin",
      cache: "no-store",
    });
    if (resp.ok) {
      const session = (await resp.json()) as Partial<WebSessionResponse>;
      if (
        session &&
        session.mode === "web" &&
        typeof session.csrf_token === "string" &&
        session.app_info
      ) {
        const validSession = session as WebSessionResponse;
        return {
          kind: "web",
          web: createWebPanelTransport(validSession.csrf_token),
          session: validSession,
        };
      }
    }
    if (resp.status === 401 || resp.status === 429) {
      return { kind: "web_unauthenticated", status: resp.status };
    }
  } catch {
    // Standalone Vite preview without backend.
  }

  return { kind: "preview" };
}
