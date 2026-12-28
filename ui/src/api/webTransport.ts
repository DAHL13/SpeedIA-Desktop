import type {
  LogEntry,
  ProfileChangedEvent,
  TelemetrySample,
  TelemetrySnapshot,
} from "../types/speedia";
import {
  WebSessionExpiredError,
  type WebEventHandlers,
  type WebLogsResponse,
  type WebModelsResponse,
  type WebPanelTransport,
  type WebProfilesResponse,
  type WebSessionResponse,
  type WebStatusResponse,
} from "./types";

async function parseErrorMessage(resp: Response): Promise<string> {
  try {
    const body = (await resp.json()) as { error?: string };
    if (typeof body.error === "string" && body.error.trim().length > 0) {
      return body.error;
    }
  } catch {
    // Ignore malformed error body.
  }
  return `HTTP ${resp.status}`;
}

export function createWebPanelTransport(initialCsrfToken: string): WebPanelTransport {
  let csrfToken = initialCsrfToken;

  async function requestJson<T>(
    path: string,
    init?: RequestInit,
  ): Promise<T> {
    const headers = new Headers(init?.headers);
    if (init?.method && init.method !== "GET" && init.method !== "HEAD") {
      headers.set("X-SpeedIA-CSRF", csrfToken);
      headers.set("Content-Type", "application/json");
    }

    const resp = await fetch(path, {
      ...init,
      credentials: "same-origin",
      cache: "no-store",
      headers,
    });

    if (resp.status === 401 || resp.status === 429) {
      const msg = await parseErrorMessage(resp);
      throw new WebSessionExpiredError(resp.status, msg);
    }

    if (!resp.ok) {
      const msg = await parseErrorMessage(resp);
      throw new Error(msg);
    }

    return (await resp.json()) as T;
  }

  return {
    async getSession(): Promise<WebSessionResponse> {
      const data = await requestJson<WebSessionResponse>("/api/session");
      csrfToken = data.csrf_token;
      return data;
    },
    getStatus: () => requestJson<WebStatusResponse>("/api/status"),
    getTelemetry: () => requestJson<TelemetrySnapshot>("/api/telemetry"),
    getModels: () => requestJson<WebModelsResponse>("/api/models"),
    getProfiles: () => requestJson<WebProfilesResponse>("/api/profiles"),
    getLogs: () => requestJson<WebLogsResponse>("/api/logs"),
    startEngine: (modelId, profileId) =>
      requestJson<WebStatusResponse>("/api/engine/start", {
        method: "POST",
        body: JSON.stringify({ model_id: modelId, profile_id: profileId }),
      }),
    stopEngine: () =>
      requestJson<WebStatusResponse>("/api/engine/stop", {
        method: "POST",
        body: "{}",
      }),
    subscribeEvents(handlers: WebEventHandlers): () => void {
      if (typeof EventSource === "undefined") {
        return () => {};
      }
      const source = new EventSource("/events");
      const safeParse = <T,>(raw: string): T | null => {
        try {
          return JSON.parse(raw) as T;
        } catch {
          return null;
        }
      };

      const onStatus = (ev: MessageEvent<string>) => {
        const parsed = safeParse<WebStatusResponse>(ev.data);
        if (parsed && handlers.onStatus) handlers.onStatus(parsed);
      };
      const onTelemetry = (ev: MessageEvent<string>) => {
        const parsed = safeParse<TelemetrySample>(ev.data);
        if (parsed && handlers.onTelemetry) handlers.onTelemetry(parsed);
      };
      const onLog = (ev: MessageEvent<string>) => {
        const parsed = safeParse<LogEntry>(ev.data);
        if (parsed && handlers.onLog) handlers.onLog(parsed);
      };
      const onProfile = (ev: MessageEvent<string>) => {
        const parsed = safeParse<ProfileChangedEvent>(ev.data);
        if (parsed && handlers.onProfileChanged) {
          handlers.onProfileChanged(parsed);
        }
      };

      source.addEventListener("engine_status", onStatus as EventListener);
      source.addEventListener("telemetry_sample", onTelemetry as EventListener);
      source.addEventListener("engine_log", onLog as EventListener);
      source.addEventListener("profile_changed", onProfile as EventListener);
      source.onopen = () => {
        if (handlers.onOpen) handlers.onOpen();
      };
      source.onerror = () => {
        if (handlers.onError) handlers.onError();
      };

      return () => {
        source.onopen = null;
        source.onerror = null;
        source.removeEventListener("engine_status", onStatus as EventListener);
        source.removeEventListener(
          "telemetry_sample",
          onTelemetry as EventListener,
        );
        source.removeEventListener("engine_log", onLog as EventListener);
        source.removeEventListener(
          "profile_changed",
          onProfile as EventListener,
        );
        source.close();
      };
    },
  };
}
