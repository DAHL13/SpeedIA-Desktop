import { describe, expect, it } from "vitest";

import type { ModelEntry } from "../types/speedia";
import {
  collectQuantizationOptions,
  filterModels,
  getPerformanceTgSpeed,
  sortModels,
} from "./models";

function makeModel(overrides: Partial<ModelEntry>): ModelEntry {
  return {
    path: "C:\\Modelos\\demo.gguf",
    folder: "C:\\Modelos",
    name: "Demo Model",
    file_name: "demo.gguf",
    total_size_bytes: 2_000_000_000,
    fast_hash: "abc",
    architecture: "llama",
    quantization: "q4_k_m",
    quantization_label: "Q4_K_M",
    parameter_label: "3B",
    architecture_kind: { kind: "dense" },
    max_context_tokens: 131072,
    fit_max_context_tokens: 65536,
    multipart: { status: "single_file" },
    fit_status: "fits",
    fits: true,
    performance: {
      source: "estimated",
      tg_tokens_per_sec: 20.0,
      effective_bandwidth_gbps: 40.4,
      active_bytes_per_token: 2_000_000_000,
      efficiency_factor: 0.79,
    },
    modified_unix_secs: 1000,
    ...overrides,
  };
}

describe("models utils", () => {
  const models: ModelEntry[] = [
    makeModel({
      name: "Llama 3.2 3B Instruct",
      total_size_bytes: 2_019_377_696,
      quantization_label: "Q4_K_M",
      fit_status: "fits",
      performance: {
        source: "measured",
        tg_tokens_per_sec: 20.4,
        pp_tokens_per_sec: 126.5,
        goal: "fast",
      },
    }),
    makeModel({
      name: "gpt-oss-20b",
      total_size_bytes: 12_109_566_624,
      quantization: "mxfp4_moe",
      quantization_label: "MXFP4_MOE",
      parameter_label: "32x2.4B",
      architecture: "gpt-oss",
      architecture_kind: {
        kind: "moe",
        expert_count: 32,
        expert_used_count: 4,
      },
      fit_status: "fits_tight",
      performance: {
        source: "partial",
        tg_tokens_per_sec: 13.5,
        pp_tokens_per_sec: 80.6,
        goal: "fast",
        steps_done: 8,
        steps_total: 12,
      },
    }),
    makeModel({
      name: "Huge 70B",
      total_size_bytes: 40_000_000_000,
      quantization_label: "Q4_K_M",
      fit_status: "does_not_fit",
      fits: false,
      performance: {
        source: "unavailable",
        reason_code: "unknown_ram_bandwidth",
        reason: "RAM speed unknown",
      },
    }),
  ];

  it("collects unique sorted quantization labels", () => {
    expect(collectQuantizationOptions(models)).toEqual(["MXFP4_MOE", "Q4_K_M"]);
  });

  it("filters by fit status, quantization, performance source, and text query", () => {
    expect(
      filterModels(models, {
        search: "",
        fit: "fits",
        quantization: "all",
        performance: "all",
      }).map((m) => m.name),
    ).toEqual(["Llama 3.2 3B Instruct"]);

    expect(
      filterModels(models, {
        search: "oss",
        fit: "all",
        quantization: "MXFP4_MOE",
        performance: "partial",
      }).map((m) => m.name),
    ).toEqual(["gpt-oss-20b"]);
  });

  it("sorts by size and speed while placing unavailable speeds last", () => {
    expect(sortModels(models, "size", "asc").map((m) => m.name)).toEqual([
      "Llama 3.2 3B Instruct",
      "gpt-oss-20b",
      "Huge 70B",
    ]);
    expect(sortModels(models, "speed", "desc").map((m) => m.name)).toEqual([
      "Llama 3.2 3B Instruct",
      "gpt-oss-20b",
      "Huge 70B",
    ]);
    expect(getPerformanceTgSpeed(models[2].performance)).toBeNull();
  });

  it("treats measured_other_power_state as measured in filters and sorting (E6-03)", () => {
    const batteryMeasured = makeModel({
      name: "Battery Bench 3B",
      performance: {
        source: "measured_other_power_state",
        tg_tokens_per_sec: 19.9,
        pp_tokens_per_sec: 120.0,
        goal: "fast",
        power_state: "battery",
      },
    });
    expect(getPerformanceTgSpeed(batteryMeasured.performance)).toBe(19.9);
    const filtered = filterModels([batteryMeasured, ...models], {
      search: "",
      fit: "all",
      quantization: "all",
      performance: "measured",
    });
    expect(filtered.map((m) => m.name)).toEqual([
      "Battery Bench 3B",
      "Llama 3.2 3B Instruct",
    ]);
  });
});
