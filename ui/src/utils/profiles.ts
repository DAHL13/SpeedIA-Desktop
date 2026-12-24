import type {
  EngineConfig,
  ParamCatalog,
  ParamDefinition,
  SupportedFlags,
} from "../types/speedia";

export interface ConfigDiffEntry {
  param: ParamDefinition;
  suggested: unknown;
  current: unknown;
}

/** Reads the value of catalog parameter `id` from an `EngineConfig`. */
export function getConfigParamValue(config: EngineConfig, id: string): unknown {
  switch (id) {
    case "model_path":
      return config.model_path;
    case "host":
      return config.host;
    case "port":
      return config.port;
    case "threads":
      return config.threads;
    case "gpu_layers":
      return config.gpu_layers;
    case "ctx_size":
      return config.ctx_size;
    case "batch_size":
      return config.batch_size;
    case "ubatch_size":
      return config.ubatch_size;
    case "flash_attn":
      return config.flash_attn;
    case "cache_type_k":
      return config.cache_type_k;
    case "cache_type_v":
      return config.cache_type_v;
    case "no_mmap":
      return config.no_mmap;
    case "mlock":
      return config.mlock;
    case "no_op_offload":
      return Boolean(config.no_op_offload);
    case "cpu_moe":
      return config.cpu_moe;
    case "n_cpu_moe":
      return config.n_cpu_moe;
    case "override_tensors":
      return config.override_tensors;
    default:
      return undefined;
  }
}

/** Returns a shallow-cloned `EngineConfig` with catalog parameter `id` updated. */
export function setConfigParamValue(
  config: EngineConfig,
  id: string,
  value: unknown,
): EngineConfig {
  const next: EngineConfig = {
    ...config,
    override_tensors: [...config.override_tensors],
  };

  switch (id) {
    case "model_path":
      next.model_path = typeof value === "string" ? value : "";
      break;
    case "host":
      next.host = typeof value === "string" ? value : "127.0.0.1";
      break;
    case "port":
      next.port = typeof value === "number" && Number.isFinite(value) ? value : 8080;
      break;
    case "threads":
      next.threads = typeof value === "number" && Number.isFinite(value) ? value : null;
      break;
    case "gpu_layers":
      next.gpu_layers = typeof value === "number" && Number.isFinite(value) ? value : null;
      break;
    case "ctx_size":
      next.ctx_size = typeof value === "number" && Number.isFinite(value) ? value : null;
      break;
    case "batch_size":
      next.batch_size = typeof value === "number" && Number.isFinite(value) ? value : null;
      break;
    case "ubatch_size":
      next.ubatch_size = typeof value === "number" && Number.isFinite(value) ? value : null;
      break;
    case "flash_attn":
      next.flash_attn =
        value === "auto" || value === "on" || value === "off" ? value : null;
      break;
    case "cache_type_k":
      next.cache_type_k =
        value === "f16" || value === "q8_0" || value === "q4_0" ? value : null;
      break;
    case "cache_type_v":
      next.cache_type_v =
        value === "f16" || value === "q8_0" || value === "q4_0" ? value : null;
      break;
    case "no_mmap":
      next.no_mmap = Boolean(value);
      break;
    case "mlock":
      next.mlock = Boolean(value);
      break;
    case "no_op_offload":
      next.no_op_offload = Boolean(value);
      break;
    case "cpu_moe":
      next.cpu_moe = Boolean(value);
      break;
    case "n_cpu_moe":
      next.n_cpu_moe = typeof value === "number" && Number.isFinite(value) ? value : null;
      break;
    case "override_tensors":
      next.override_tensors = Array.isArray(value)
        ? value.map((item) => String(item).trim()).filter((item) => item.length > 0)
        : [];
      break;
    default:
      break;
  }

  return next;
}

function valuesEqual(a: unknown, b: unknown): boolean {
  if (Array.isArray(a) && Array.isArray(b)) {
    return a.length === b.length && a.every((v, idx) => v === b[idx]);
  }
  return a === b;
}

/** Computes differences between a user-edited config and a suggested profile config. */
export function diffConfigs(
  current: EngineConfig,
  suggested: EngineConfig,
  catalog: ParamCatalog,
): ConfigDiffEntry[] {
  const diffs: ConfigDiffEntry[] = [];
  for (const param of catalog.parameters) {
    if (!param.visible_in_advanced) {
      continue;
    }
    const curVal = getConfigParamValue(current, param.id);
    const sugVal = getConfigParamValue(suggested, param.id);
    if (!valuesEqual(curVal, sugVal)) {
      diffs.push({
        param,
        suggested: sugVal,
        current: curVal,
      });
    }
  }
  return diffs;
}

/** Checks whether a catalog parameter has a supported flag in the probed llama.cpp build. */
export function isParamSupported(
  param: ParamDefinition,
  supported: SupportedFlags | null,
): boolean {
  if (!supported) {
    return true;
  }
  if (param.aliases.some((alias) => supported.flags.includes(alias))) {
    return true;
  }
  // Modern llama.cpp builds replace --no-mmap and --mlock with -lm / --load-mode.
  if (
    (param.id === "no_mmap" || param.id === "mlock") &&
    (supported.flags.includes("-lm") || supported.flags.includes("--load-mode"))
  ) {
    return true;
  }
  return false;
}

/** Parameters consumed by Ollama (`OLLAMA_*` env vars or `/api/generate` request options). */
export const OLLAMA_SUPPORTED_PARAM_IDS: ReadonlySet<string> = new Set([
  "host",
  "port",
  "ctx_size",
  "flash_attn",
  "cache_type_k",
  "cache_type_v",
  "threads",
  "gpu_layers",
  "batch_size",
]);

/** Returns `true` when `paramId` is supported by Ollama (H5-12). */
export function isParamSupportedByOllama(paramId: string): boolean {
  return OLLAMA_SUPPORTED_PARAM_IDS.has(paramId);
}

/** Strips GGUF/`llama.cpp`-only fields so Ollama launches never inherit stale GGUF tuning (H5-12). */
export function sanitizeConfigForOllamaLaunch(
  baseCfg: EngineConfig,
  modelName: string,
  port: number,
): EngineConfig {
  return {
    ...baseCfg,
    model_path: modelName.trim(),
    host: "127.0.0.1",
    port,
    ubatch_size: null,
    no_mmap: false,
    mlock: false,
    no_op_offload: false,
    cpu_moe: false,
    n_cpu_moe: null,
    override_tensors: [],
  };
}

/** Formats a parameter value for display in the comparison table. */
export function formatParamValue(
  value: unknown,
  autoLabel: string,
  yesLabel: string,
  noLabel: string,
): string {
  if (value === null || value === undefined || value === "") {
    return autoLabel;
  }
  if (typeof value === "boolean") {
    return value ? yesLabel : noLabel;
  }
  if (Array.isArray(value)) {
    return value.length === 0 ? noLabel : value.join(", ");
  }
  return String(value);
}
