import { describe, expect, it } from "vitest";

import type { TelemetrySample } from "../types/speedia";
import {
  appendTelemetrySample,
  buildSparklinePoints,
  computeRamUsagePercent,
} from "./telemetry";

function makeSample(ts: number, ramUsedGiB: number, cpu: number): TelemetrySample {
  const GiB = 1024 ** 3;
  return {
    timestamp_unix_ms: ts,
    engine_status: { state: "stopped" },
    engine_pid: null,
    system_cpu_percent: { status: "known", value: cpu },
    system_ram_used_bytes: { status: "known", value: ramUsedGiB * GiB },
    system_ram_total_bytes: { status: "known", value: 32 * GiB },
    engine_cpu_percent: null,
    engine_ram_bytes: null,
    tokens_per_sec: { status: "unknown", reason: "Engine is not running." },
    prompt_tokens_per_sec: { status: "unknown", reason: "Engine is not running." },
    tokens_unavailable_code: "engine_not_running",
    requests_processing: null,
    hardware: {
      gpu_name: "AMD Radeon (TM) Graphics",
      gpu_utilization_percent: { status: "known", value: 12 },
      gpu_vram_used_bytes: { status: "known", value: GiB },
      gpu_vram_total_bytes: { status: "known", value: 2 * GiB },
      gpu_temperature_celsius: { status: "unknown", reason: "No NVML" },
      gpu_temperature_unavailable_code: "gpu_temperature_unavailable",
      system_temperature_celsius: { status: "known", value: 64.1 },
      gpu_source: "windows_pdh",
      temperature_source: "windows_acpi_thermal_zone",
    },
  };
}

describe("telemetry utils", () => {
  it("caps history ring buffer at capacity", () => {
    let history: TelemetrySample[] = [];
    for (let i = 0; i < 305; i += 1) {
      history = appendTelemetrySample(history, makeSample(i, 16, 25), 300);
    }
    expect(history).toHaveLength(300);
    expect(history[0].timestamp_unix_ms).toBe(5);
    expect(history[299].timestamp_unix_ms).toBe(304);
  });

  it("computes RAM usage percentage and sparkline coordinates cleanly", () => {
    const sample = makeSample(1, 16, 50);
    expect(computeRamUsagePercent(sample)).toBeCloseTo(50, 1);

    const pts = buildSparklinePoints([0, 50, 100], 200, 100, 100, 10);
    expect(pts).toBe("10.0,90.0 100.0,50.0 190.0,10.0");
    expect(buildSparklinePoints([], 200, 100, 100)).toBe("");
  });
});
