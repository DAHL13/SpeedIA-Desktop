import type { QuantizationType } from "../types/speedia";

const GIB = 1024 * 1024 * 1024;
const MIB = 1024 * 1024;
const KIB = 1024;

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) {
    return "0 B";
  }
  if (bytes >= GIB) {
    return `${(bytes / GIB).toFixed(2)} GiB`;
  }
  if (bytes >= MIB) {
    return `${(bytes / MIB).toFixed(1)} MiB`;
  }
  if (bytes >= KIB) {
    return `${(bytes / KIB).toFixed(1)} KiB`;
  }
  return `${Math.round(bytes)} B`;
}

export function formatTokens(tokens: number): string {
  if (!Number.isFinite(tokens) || tokens <= 0) {
    return "0";
  }
  if (tokens >= 1024 && tokens % 1024 === 0) {
    return `${tokens.toLocaleString()} (${tokens / 1024}K)`;
  }
  return tokens.toLocaleString();
}

export function formatPercent(part: number, total: number): string {
  if (!Number.isFinite(part) || !Number.isFinite(total) || total <= 0) {
    return "0%";
  }
  return `${Math.round((part / total) * 100)}%`;
}

export function formatQuantization(
  quant: QuantizationType,
  unknownLabel = "UNKNOWN",
): string {
  if (typeof quant === "string") {
    return quant.toUpperCase();
  }
  if (quant.unknown.file_type !== null) {
    return `${unknownLabel} (${quant.unknown.file_type})`;
  }
  return unknownLabel;
}

// Strips ANSI CSI/OSC/2-byte escape sequences, Unicode BiDi formatting controls,
// and non-printable control characters (preserving horizontal tab `\t`).
const ANSI_ESCAPE_RE =
  // eslint-disable-next-line no-control-regex
  /\u001b(?:\[[0-?]*[ -/]*[@-~]|\][^\u0007\u001b]*(?:\u0007|\u001b\\)|[@-Z\\-_])/g;
const BIDI_AND_CONTROL_RE =
  // eslint-disable-next-line no-control-regex
  /[\u0000-\u0008\u000a-\u001f\u007f-\u009f\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/g;

export function sanitizeDisplayText(text: string): string {
  return text.replace(ANSI_ESCAPE_RE, "").replace(BIDI_AND_CONTROL_RE, "");
}

const LOOPBACK_ENDPOINT_RE = /^http:\/\/127\.0\.0\.1:(\d{1,5})\/?$/;

/**
 * Extracts the validated TCP port from a strict `http://127.0.0.1:<port>` loopback URL.
 */
export function parseLoopbackPort(
  url: string | null | undefined,
): number | null {
  if (!url) {
    return null;
  }
  const match = LOOPBACK_ENDPOINT_RE.exec(url.trim());
  if (!match) {
    return null;
  }
  const port = Number.parseInt(match[1], 10);
  return Number.isInteger(port) && port >= 1 && port <= 65535 ? port : null;
}

/**
 * Validates that a server endpoint is strictly HTTP on IPv4 loopback `127.0.0.1`
 * with a valid port (1..65535), preventing `javascript:` or non-loopback links.
 */
export function isSafeLoopbackEndpoint(
  url: string | null | undefined,
): url is string {
  return parseLoopbackPort(url) !== null;
}

/**
 * Formats the terminal command to chat with a running Ollama server (Decision D32).
 * Includes `OLLAMA_HOST=127.0.0.1:<port>` when the port is not the standard `11434`.
 */
export function formatOllamaRunCommand(
  endpoint: string,
  modelName: string | null | undefined,
  fallbackModel = "<model>",
): string {
  const safeModel = sanitizeDisplayText(modelName?.trim() || "") || fallbackModel;
  const port = parseLoopbackPort(endpoint);
  if (port !== null && port !== 11434) {
    return `OLLAMA_HOST=127.0.0.1:${port} ollama run ${safeModel}`;
  }
  return `ollama run ${safeModel}`;
}
