import { describe, expect, it } from "vitest";

import type { EngineConfig, ParamCatalog, ParamDefinition } from "../types/speedia";
import {
  diffConfigs,
  formatParamValue,
  getConfigParamValue,
  isParamSupported,
  isParamSupportedByOllama,
  sanitizeConfigForOllamaLaunch,
  setConfigParamValue,
} from "./profiles";

const BASE_CONFIG: EngineConfig = {
  schema: "speedia.engine_config.v1",
  model_path: "model.gguf",
  host: "127.0.0.1",
  port: 8080,
  threads: 6,
  gpu_layers: 32,
  ctx_size: 8192,
  batch_size: 2048,
  ubatch_size: 512,
  flash_attn: "on",
  cache_type_k: null,
  cache_type_v: null,
  no_mmap: true,
  mlock: true,
  cpu_moe: false,
  n_cpu_moe: null,
  override_tensors: [],
};

function makeParam(
  id: string,
  flag: string,
  aliases: string[],
  visible_in_advanced = true,
): ParamDefinition {
  return {
    id,
    flag,
    aliases,
    param_type: "integer",
    nullable: true,
    range: null,
    options: [],
    default: null,
    risk: "safe",
    category: "compute",
    benchmarked: true,
    visible_in_advanced,
    label: { en: id, es: id },
    description: { en: id, es: id },
  };
}

describe("profile utilities", () => {
  it("reads, updates, and diffs EngineConfig values via catalog IDs", () => {
    const updated = setConfigParamValue(BASE_CONFIG, "threads", 4);
    const withOverrides = setConfigParamValue(updated, "override_tensors", [
      " .ffn_.*_exps.=CPU ",
      "",
    ]);

    expect(getConfigParamValue(withOverrides, "threads")).toBe(4);
    expect(getConfigParamValue(withOverrides, "override_tensors")).toEqual([
      ".ffn_.*_exps.=CPU",
    ]);
    expect(BASE_CONFIG.threads).toBe(6);

    const catalog: ParamCatalog = {
      schema: "speedia.param_catalog.v1",
      parameters: [
        makeParam("threads", "-t", ["-t", "--threads"]),
        makeParam("ctx_size", "-c", ["-c", "--ctx-size"]),
        makeParam("override_tensors", "-ot", ["-ot", "--override-tensor"]),
        makeParam("model_path", "-m", ["-m", "--model"], false),
      ],
    };

    const diffs = diffConfigs(withOverrides, BASE_CONFIG, catalog);
    expect(diffs.map((d) => d.param.id)).toEqual(["threads", "override_tensors"]);
  });

  it("recognizes -lm compatibility for no_mmap and mlock and formats values", () => {
    const mlockParam = makeParam("mlock", "--mlock", ["--mlock"]);
    const cpuMoeParam = makeParam("cpu_moe", "--cpu-moe", ["--cpu-moe", "-cmoe"]);

    const modernFlags = {
      flags: ["--host", "--port", "-lm"],
      flash_attn_style: "value_flag" as const,
    };

    expect(isParamSupported(mlockParam, modernFlags)).toBe(true);
    expect(isParamSupported(cpuMoeParam, modernFlags)).toBe(false);
    expect(isParamSupported(cpuMoeParam, null)).toBe(true);

    expect(formatParamValue(null, "Auto", "Yes", "No")).toBe("Auto");
    expect(formatParamValue(true, "Auto", "Yes", "No")).toBe("Yes");
    expect(formatParamValue(false, "Auto", "Yes", "No")).toBe("No");
    expect(formatParamValue(["a=CPU"], "Auto", "Yes", "No")).toBe("a=CPU");
  });

  it("H5-12: sanitizes GGUF-only fields for Ollama launch and checks Ollama parameter support", () => {
    const cleaned = sanitizeConfigForOllamaLaunch(
      {
        ...BASE_CONFIG,
        mlock: true,
        no_mmap: true,
        no_op_offload: true,
        cpu_moe: true,
        n_cpu_moe: 4,
        ubatch_size: 512,
        override_tensors: [".ffn_.*_exps.=CPU"],
        host: "0.0.0.0",
        port: 8080,
      },
      " qwen2.5:3b ",
      11434,
    );
    expect(cleaned.host).toBe("127.0.0.1");
    expect(cleaned.port).toBe(11434);
    expect(cleaned.model_path).toBe("qwen2.5:3b");
    expect(cleaned.mlock).toBe(false);
    expect(cleaned.no_mmap).toBe(false);
    expect(cleaned.no_op_offload).toBe(false);
    expect(cleaned.cpu_moe).toBe(false);
    expect(cleaned.n_cpu_moe).toBeNull();
    expect(cleaned.ubatch_size).toBeNull();
    expect(cleaned.override_tensors).toEqual([]);
    expect(cleaned.ctx_size).toBe(8192);

    expect(isParamSupportedByOllama("ctx_size")).toBe(true);
    expect(isParamSupportedByOllama("flash_attn")).toBe(true);
    expect(isParamSupportedByOllama("mlock")).toBe(false);
    expect(isParamSupportedByOllama("cpu_moe")).toBe(false);
  });
});
