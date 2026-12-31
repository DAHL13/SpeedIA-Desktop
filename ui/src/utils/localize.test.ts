import { describe, expect, it } from "vitest";

import i18n from "../i18n";
import { formatQuantization } from "./format";
import {
  formatDryRunRecord,
  formatEngineNote,
  formatGpuDetectionNote,
  formatHeuristicNote,
  formatOmittedFlagReason,
  formatPlanAlternativeLabel,
  formatPlanWarning,
  formatPriorityLabel,
  formatRestoredActionSummary,
  formatSafetyWarning,
  formatTunerAlternativeLabel,
  formatTunerCandidateLabel,
  formatTunerWarning,
  formatUserError,
} from "./localize";

describe("Spanish localization of backend-generated strings (H3-15)", () => {
  it("localizes GPU notes, planner alternatives, omitted flag reasons, and unknown quantization", async () => {
    await i18n.changeLanguage("es");
    const t = i18n.t.bind(i18n);

    expect(
      formatGpuDetectionNote(
        "Detected via OS graphics API (llama.cpp binary not probed yet)",
        "os_api_fallback",
        t,
      ),
    ).toContain("API gráfica del SO");

    expect(
      formatPlanAlternativeLabel(
        {
          kind: "lower_context",
          label: "Reduce context to 2048 tokens",
          fits: true,
          target_ctx: 2048,
          kv_cache_type: "f16",
          gpu_layers: null,
          cpu_moe: false,
          quantization: "Q4_K_M",
          estimated_ram_required_bytes: 1024,
          estimated_vram_required_bytes: null,
        },
        t,
      ),
    ).toContain("Reducir contexto");

    expect(
      formatOmittedFlagReason(
        {
          param: "flash_attn",
          flag: "-fa",
          reason: "this build only supports boolean -fa without 'auto'",
          reason_code: "boolean_flash_attn_only",
        },
        t,
      ),
    ).toContain("esta compilación solo admite");

    expect(
      formatQuantization({ unknown: { file_type: 99 } }, t("common.unknown").toUpperCase()),
    ).toBe("DESCONOCIDO (99)");

    const ollamaEs = formatOmittedFlagReason(
      {
        param: "mlock",
        flag: "--mlock",
        reason: "Not exposed as an Ollama environment variable.",
        reason_code: "not_supported_by_ollama",
      },
      t,
    );
    expect(ollamaEs).toBe("Ollama no admite este parámetro directamente");
    expect(ollamaEs.toLowerCase()).not.toContain("llama.cpp");
    expect(ollamaEs.toLowerCase()).not.toContain("instalad");

    await i18n.changeLanguage("en");
    const ollamaEn = formatOmittedFlagReason(
      {
        param: "mlock",
        flag: "--mlock",
        reason: "Not exposed as an Ollama environment variable.",
        reason_code: "not_supported_by_ollama",
      },
      i18n.t.bind(i18n),
    );
    expect(ollamaEn).toBe("Ollama does not support this parameter directly");
    expect(ollamaEn.toLowerCase()).not.toContain("llama.cpp");
    expect(ollamaEn.toLowerCase()).not.toContain("installed");
    await i18n.changeLanguage("es");
  });

  it("localizes tuner candidate labels, alternatives, and warnings in Spanish", async () => {
    await i18n.changeLanguage("es");
    const t = i18n.t.bind(i18n);

    expect(formatTunerCandidateLabel("Threads: -t 8", t)).toBe("Hilos: -t 8");
    expect(formatTunerCandidateLabel("GPU layers backoff: -ngl 16", t)).toBe(
      "Retroceso de capas GPU: -ngl 16",
    );
    expect(formatTunerCandidateLabel("Loaded from cache", t)).toBe(
      "Cargado desde caché",
    );

    expect(
      formatTunerAlternativeLabel(
        {
          kind: "lower_quantization",
          label: "With Q4_K_M quantization: ~42.5 tok/s gen (~320 tok/s prompt)",
          quantization: "Q4_K_M",
          estimated_tg_tps: 42.5,
          estimated_pp_tps: 320,
          estimated_size_bytes: null,
          max_context_tokens: 4096,
          is_measured: false,
          fits: true,
        },
        t,
      ),
    ).toContain("Con cuantización Q4_K_M");

    expect(
      formatTunerWarning(
        "Time budget (180s) reached; finalized using best measured configuration so far.",
        t,
      ),
    ).toContain("presupuesto de tiempo (180 s)");
    expect(
      formatTunerWarning(
        "Thermal or power throttling detected during benchmark repetitions (generation speed dropped >10% across runs).",
        t,
      ),
    ).toContain("estrangulamiento térmico");
  });

  it("localizes restored actions, priority labels, and dry-run log descriptions in Spanish", async () => {
    await i18n.changeLanguage("es");
    const t = i18n.t.bind(i18n);

    expect(formatPriorityLabel("above_normal", t)).toContain("Por encima");
    expect(
      formatRestoredActionSummary(
        {
          kind: "power_plan",
          summary: "Restored power plan 'Balanced' (381b4222)",
          original_plan_id: "381b4222",
          original_plan_name: "Balanced",
          pid: null,
        },
        t,
      ),
    ).toContain("Plan de energía restaurado");

    expect(
      formatDryRunRecord(
        {
          timestamp_unix_ms: 1,
          phase: "apply",
          description:
            "[dry-run] Would journal and set process priority of PID 4321 to 'above_normal'.",
        },
        t,
      ),
    ).toContain("Por encima de lo normal");

    expect(
      formatDryRunRecord(
        {
          timestamp_unix_ms: 2,
          phase: "apply",
          description:
            "[dry-run] Would journal and set process priority of the engine process to 'above_normal'.",
        },
        t,
      ),
    ).toContain("al proceso del motor");

    expect(
      formatDryRunRecord(
        {
          timestamp_unix_ms: 3,
          phase: "restore",
          description:
            "[dry-run] Would clear process priority entry for the engine process",
        },
        t,
      ),
    ).toContain("del proceso del motor");

    expect(
      formatDryRunRecord(
        {
          timestamp_unix_ms: 4,
          phase: "apply",
          description:
            "[dry-run] Would journal original plan 'Balanced' (balanced) and switch power plan to performance (Performance)",
        },
        t,
      ),
    ).toContain("Performance");

    expect(
      formatEngineNote(
        "Automatic idle unload suspended: /slots endpoint returned HTTP 501 (cannot verify active inference).",
        { kind: "idle_unload_suspended_slots_http", status_code: 501 },
        t,
      ),
    ).toContain("Descarga automática por inactividad suspendida");
    expect(
      formatEngineNote(
        "Retrying without --mlock",
        { kind: "retrying_without_mlock" },
        t,
      ),
    ).toBe("Reintentando sin --mlock");
    expect(
      formatEngineNote(
        "Restarting automatically (attempt 1/2)",
        { kind: "auto_restarting", attempt: 1, max_attempts: 2 },
        t,
      ),
    ).toContain("intento 1/2");
    expect(
      formatEngineNote(
        "Unloaded due to inactivity",
        { kind: "unloaded_due_to_inactivity" },
        t,
      ),
    ).toBe("Descargado por inactividad");
  });

  it("localizes planner warnings, safety warnings, heuristic notes, and actionable user errors in Spanish", async () => {
    await i18n.changeLanguage("es");
    const t = i18n.t.bind(i18n);

    expect(
      formatPlanWarning(
        { code: "does_not_fit", message: "Estimated footprint exceeds 90%" },
        t,
      ),
    ).toContain("supera el 90 %");

    expect(
      formatSafetyWarning(
        { code: "mlock_fallback", message: "mlock failed" },
        t,
      ),
    ).toContain("se reinició sin mlock");

    expect(
      formatHeuristicNote(
        { code: "battery_threads_reduced", message: "Reduced CPU threads" },
        t,
      ),
    ).toContain("batería");

    expect(
      formatUserError("Downloaded binary has not been accepted yet", t),
    ).toContain("SHA-256");
    expect(formatUserError("Address already in use (os error 10048)", t)).toContain(
      "127.0.0.1",
    );
    expect(formatUserError("Engine is already running", t)).toContain(
      "Detén el servidor",
    );

    const baselineTimeoutEs = formatUserError(
      "engine runtime error: autotuner timed out during baseline benchmark (240s per-trial limit)",
      t,
    );
    expect(baselineTimeoutEs).toContain("límite de tiempo");
    expect(baselineTimeoutEs).toContain("Prueba térmica extendida");
    expect(baselineTimeoutEs).not.toContain("GitHub Releases");

    const legacyBaselineTimeoutEs = formatUserError(
      "invalid engine configuration: autotuner timed out during baseline benchmark",
      t,
    );
    expect(legacyBaselineTimeoutEs).toContain("límite de tiempo");
    expect(legacyBaselineTimeoutEs).not.toContain("GitHub Releases");

    const githubTimeoutEs = formatUserError(
      "failed to query llama.cpp releases: operation timed out",
      t,
    );
    expect(githubTimeoutEs).toContain("GitHub Releases");

    const genericLocalTimeoutEs = formatUserError("local probe timed out", t);
    expect(genericLocalTimeoutEs).not.toContain("GitHub Releases");
    expect(genericLocalTimeoutEs).toContain("local probe timed out");

    expect(
      formatTunerWarning(
        "Candidate 'Threads: -t 8' exceeded the 240s per-trial timeout; skipped.",
        t,
      ),
    ).toBe("El candidato 'Hilos: -t 8' superó el límite de 240 s por prueba y se omitió.");

    expect(
      formatTunerWarning(
        "SpeedIA heuristic baseline exceeded the 240s per-trial timeout; continuing from llama.cpp defaults.",
        t,
      ),
    ).toContain("240 s por prueba");

    await i18n.changeLanguage("en");
    const baselineTimeoutEn = formatUserError(
      "engine runtime error: autotuner timed out during baseline benchmark (240s per-trial limit)",
      i18n.t.bind(i18n),
    );
    expect(baselineTimeoutEn).toContain("Extended thermal test");
    expect(baselineTimeoutEn).not.toContain("GitHub Releases");
    await i18n.changeLanguage("es");
  });
});
