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

export function formatQuantization(quant: QuantizationType): string {
  if (typeof quant === "string") {
    return quant.toUpperCase();
  }
  if (quant.unknown.file_type !== null) {
    return `UNKNOWN (${quant.unknown.file_type})`;
  }
  return "UNKNOWN";
}
