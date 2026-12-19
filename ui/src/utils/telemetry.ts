import type { TFunction } from "i18next";

import type {
  Detected,
  TelemetrySample,
  TelemetryUnavailableCode,
} from "../types/speedia";
import { sanitizeDisplayText } from "./format";

export const MAX_TELEMETRY_POINTS = 300;

export function appendTelemetrySample(
  history: TelemetrySample[],
  sample: TelemetrySample,
  capacity = MAX_TELEMETRY_POINTS,
): TelemetrySample[] {
  const cap = Math.max(1, capacity);
  const next = [...history, sample];
  if (next.length > cap) {
    return next.slice(next.length - cap);
  }
  return next;
}

export function computeRamUsagePercent(sample: TelemetrySample): number | null {
  if (
    sample.system_ram_used_bytes.status !== "known" ||
    sample.system_ram_total_bytes.status !== "known" ||
    sample.system_ram_total_bytes.value <= 0
  ) {
    return null;
  }
  const pct =
    (sample.system_ram_used_bytes.value / sample.system_ram_total_bytes.value) *
    100;
  return Number.isFinite(pct) ? Math.min(100, Math.max(0, pct)) : null;
}

export function buildSparklinePoints(
  values: Array<number | null>,
  width: number,
  height: number,
  maxValue: number,
  padding = 6,
): string {
  const usableMax = maxValue > 0 && Number.isFinite(maxValue) ? maxValue : 100;
  const innerW = Math.max(1, width - padding * 2);
  const innerH = Math.max(1, height - padding * 2);
  const count = values.length;
  if (count === 0) {
    return "";
  }

  const coords: string[] = [];
  for (let i = 0; i < count; i += 1) {
    const val = values[i];
    if (val === null || !Number.isFinite(val)) {
      continue;
    }
    const x =
      count === 1 ? padding + innerW : padding + (i / (count - 1)) * innerW;
    const ratio = Math.min(1, Math.max(0, val / usableMax));
    const y = padding + innerH - ratio * innerH;
    coords.push(`${x.toFixed(1)},${y.toFixed(1)}`);
  }
  return coords.join(" ");
}

export function formatTelemetryUnavailableReason(
  metric: Detected<unknown>,
  code: TelemetryUnavailableCode | null | undefined,
  t: TFunction,
): string {
  if (code) {
    return t(`telemetry.unavailableReasons.${code}`, {
      defaultValue:
        metric.status === "unknown"
          ? sanitizeDisplayText(metric.reason)
          : t("telemetry.notAvailable"),
    });
  }
  if (metric.status === "unknown" && metric.reason.trim().length > 0) {
    return sanitizeDisplayText(metric.reason);
  }
  return t("telemetry.notAvailable");
}
