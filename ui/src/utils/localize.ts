import type { TFunction } from "i18next";

import type {
  DryRunRecord,
  EngineNoteCode,
  EstimatedAlternative,
  GpuDetectionNoteCode,
  HeuristicNote,
  OmittedFlagWarning,
  PlanAlternative,
  PlanWarning,
  RestoredActionSummary,
  SafetyWarning,
} from "../types/speedia";
import { formatTokens, sanitizeDisplayText } from "./format";
import { formatTokensPerSec } from "./tuner";

export function formatPriorityLabel(priority: string, t: TFunction): string {
  return t(`safety.priority.${priority}`, { defaultValue: priority });
}

export function formatGpuDetectionNote(
  note: string | null,
  code: GpuDetectionNoteCode | null | undefined,
  t: TFunction,
): string | null {
  if (!note && !code) {
    return null;
  }
  if (code === "os_api_fallback") {
    return t("hardware.gpuNoteCodes.os_api_fallback");
  }
  if (code === "engine_reported_no_gpus") {
    return t("hardware.gpuNoteCodes.engine_reported_no_gpus");
  }
  if (code === "probe_and_os_failed") {
    const errPart = note?.split("failed:").slice(1).join("failed:").trim();
    if (errPart) {
      return t("hardware.gpuNoteCodes.probe_and_os_failed_detail", {
        error: sanitizeDisplayText(errPart),
      });
    }
    return t("hardware.gpuNoteCodes.probe_and_os_failed");
  }
  if (note) {
    if (note.startsWith("Detected via OS graphics API")) {
      return t("hardware.gpuNoteCodes.os_api_fallback");
    }
    if (note.startsWith("llama.cpp reported no GPU devices")) {
      return t("hardware.gpuNoteCodes.engine_reported_no_gpus");
    }
    const errMatch = note.match(
      /^llama\.cpp device probe unavailable; OS GPU detection also failed:\s*(.+)$/,
    );
    if (errMatch) {
      return t("hardware.gpuNoteCodes.probe_and_os_failed_detail", {
        error: sanitizeDisplayText(errMatch[1]),
      });
    }
    return sanitizeDisplayText(note);
  }
  return null;
}

export function formatPlanAlternativeLabel(
  alt: PlanAlternative,
  t: TFunction,
): string {
  switch (alt.kind) {
    case "lower_context":
      return t("planner.altLabels.lower_context", {
        ctx: formatTokens(alt.target_ctx),
      });
    case "quantized_kv_cache":
      return t("planner.altLabels.quantized_kv_cache", {
        kv: alt.kv_cache_type,
        ctx: formatTokens(alt.target_ctx),
      });
    case "cpu_gpu_split":
      return t("planner.altLabels.cpu_gpu_split", {
        ngl: alt.gpu_layers ?? 0,
      });
    case "moe_expert_offload":
      return alt.gpu_layers !== null
        ? t("planner.altLabels.moe_expert_offload_gpu", {
            ngl: alt.gpu_layers,
          })
        : t("planner.altLabels.moe_expert_offload");
    case "lower_quantization":
      return t("planner.altLabels.lower_quantization", {
        quant: sanitizeDisplayText(alt.quantization),
      });
  }
}

export function formatOmittedFlagReason(
  warning: OmittedFlagWarning,
  t: TFunction,
): string {
  if (warning.reason_code) {
    return t(`engine.omittedReasons.${warning.reason_code}`, {
      defaultValue: warning.reason,
    });
  }
  if (warning.reason.includes("boolean -fa")) {
    return t("engine.omittedReasons.boolean_flash_attn_only");
  }
  if (warning.reason.includes("not supported by the installed llama.cpp build")) {
    return t("engine.omittedReasons.unsupported_by_build");
  }
  return sanitizeDisplayText(warning.reason);
}

export function formatRestoredActionSummary(
  action: RestoredActionSummary,
  t: TFunction,
): string {
  if (action.kind === "power_plan" && action.original_plan_name) {
    return t("recovery.restoredPowerPlan", {
      name: sanitizeDisplayText(action.original_plan_name),
      id: sanitizeDisplayText(action.original_plan_id ?? ""),
    });
  }
  if (action.kind === "process_priority" && action.pid !== null) {
    const origMatch = action.summary.match(/\(original:\s*([a-z_]+)\)/i);
    if (origMatch) {
      return t("recovery.restoredProcessPriorityWithOriginal", {
        pid: action.pid,
        original: formatPriorityLabel(origMatch[1], t),
      });
    }
    return t("recovery.restoredProcessPriority", { pid: action.pid });
  }
  return sanitizeDisplayText(action.summary);
}

export function formatDryRunRecord(
  record: DryRunRecord,
  t: TFunction,
): string {
  const desc = record.description;

  if (desc.includes("Running on battery power; would skip switching power plan.")) {
    return t("safety.dryRunMessages.skippedBattery");
  }
  if (desc.includes("Power plan switching unsupported on this platform.")) {
    return t("safety.dryRunMessages.powerPlanUnsupported");
  }

  let m = desc.match(
    /^\[dry-run\] Power plan is already '([^']*)' \(([^)]+)\); no change needed\.$/,
  );
  if (m) {
    return t("safety.dryRunMessages.powerPlanAlreadyOptimal", {
      name: sanitizeDisplayText(m[1]),
      id: sanitizeDisplayText(m[2]),
    });
  }

  m = desc.match(
    /^\[dry-run\] Would journal original plan '([^']*)' \(([^)]+)\) and (?:switch power plan to|run powercfg \/setactive) (\S+) \(([^)]+)\)$/,
  );
  if (m) {
    return t("safety.dryRunMessages.wouldSwitchPowerPlan", {
      originalName: sanitizeDisplayText(m[1]),
      originalId: sanitizeDisplayText(m[2]),
      targetId: sanitizeDisplayText(m[3]),
      targetName: sanitizeDisplayText(m[4]),
    });
  }

  m = desc.match(
    /^\[dry-run\] High Performance power plan absent; would keep '([^']*)' \(([^)]+)\)\.$/,
  );
  if (m) {
    return t("safety.dryRunMessages.highPerfAbsent", {
      name: sanitizeDisplayText(m[1]),
      id: sanitizeDisplayText(m[2]),
    });
  }

  m = desc.match(/^\[dry-run\] Could not inspect power plan:\s*(.+)$/);
  if (m) {
    return t("safety.dryRunMessages.inspectPowerPlanFailed", {
      error: sanitizeDisplayText(m[1]),
    });
  }

  m = desc.match(
    /^\[dry-run\] Would journal and set process priority of PID (\d+) to '([^']+)'\.$/,
  );
  if (m) {
    return t("safety.dryRunMessages.wouldSetPriority", {
      pid: m[1],
      priority: formatPriorityLabel(m[2], t),
    });
  }

  m = desc.match(
    /^\[dry-run\] Would journal and set process priority of the engine process to '([^']+)'\.$/,
  );
  if (m) {
    return t("safety.dryRunMessages.wouldSetPriorityEngine", {
      priority: formatPriorityLabel(m[1], t),
    });
  }

  m = desc.match(
    /^\[dry-run\] Would update tracked engine PID to (\d+) and set priority '([^']+)'\.$/,
  );
  if (m) {
    return t("safety.dryRunMessages.wouldUpdatePidPriority", {
      pid: m[1],
      priority: formatPriorityLabel(m[2], t),
    });
  }

  m = desc.match(/^\[dry-run\] Would restore power plan '([^']*)' \(([^)]+)\)$/);
  if (m) {
    return t("safety.dryRunMessages.wouldRestorePowerPlan", {
      name: sanitizeDisplayText(m[1]),
      id: sanitizeDisplayText(m[2]),
    });
  }

  m = desc.match(
    /^\[dry-run\] Would restore power plan '([^']*)' \(([^)]+)\) after unexpected exit\.$/,
  );
  if (m) {
    return t("safety.dryRunMessages.wouldRecoverPowerPlan", {
      name: sanitizeDisplayText(m[1]),
      id: sanitizeDisplayText(m[2]),
    });
  }

  m = desc.match(
    /^\[dry-run\] Would clear process priority entry for PID (\d+)$/,
  );
  if (m) {
    return t("safety.dryRunMessages.wouldClearPriority", { pid: m[1] });
  }

  if (desc === "[dry-run] Would clear process priority entry for the engine process") {
    return t("safety.dryRunMessages.wouldClearPriorityEngine");
  }

  m = desc.match(
    /^\[dry-run\] Engine PID (\d+) is active; would preserve journal entry '([^']*)'\.$/,
  );
  if (m) {
    return t("safety.dryRunMessages.wouldPreserveActiveEntry", {
      pid: m[1],
      entryId: sanitizeDisplayText(m[2]),
    });
  }

  m = desc.match(
    /^\[dry-run\] Would remove stale process priority entry for dead PID (\d+)\.$/,
  );
  if (m) {
    return t("safety.dryRunMessages.wouldRemoveStalePriority", { pid: m[1] });
  }

  return sanitizeDisplayText(desc);
}

export function formatTunerAlternativeLabel(
  alt: EstimatedAlternative,
  t: TFunction,
): string {
  const tg = formatTokensPerSec(alt.estimated_tg_tps);
  const pp = Math.round(alt.estimated_pp_tps).toString();
  switch (alt.kind) {
    case "lower_quantization":
      return t("tuner.altLabels.lower_quantization", {
        quant: sanitizeDisplayText(alt.quantization ?? ""),
        tg,
        pp,
      });
    case "quantized_kv_long_context":
      return t("tuner.altLabels.quantized_kv_long_context", {
        ctx: alt.max_context_tokens ? formatTokens(alt.max_context_tokens) : "-",
        tg,
      });
    case "lightweight_cooler": {
      const threadsFromLabel = alt.label.match(/\((\d+)\s+threads/i)?.[1];
      const threads = alt.threads ?? (threadsFromLabel ? Number(threadsFromLabel) : 1);
      const ctx = alt.max_context_tokens ? formatTokens(alt.max_context_tokens) : "2K";
      return t("tuner.altLabels.lightweight_cooler", { threads, ctx, tg });
    }
    case "cpu_only_fallback":
      return t("tuner.altLabels.cpu_only_fallback", { tg, pp });
    case "gpu_offload": {
      const nglFromLabel = alt.label.match(/-ngl\s+(\d+)/)?.[1];
      const ngl = alt.gpu_layers ?? (nglFromLabel ? Number(nglFromLabel) : 0);
      return t("tuner.altLabels.gpu_offload", { ngl, tg });
    }
  }
}

export function formatTunerCandidateLabel(label: string, t: TFunction): string {
  const clean = sanitizeDisplayText(label);
  if (clean === "llama.cpp defaults") {
    return t("tuner.candidateLabels.defaults");
  }
  if (clean === "Loaded from cache") {
    return t("tuner.candidateLabels.loadedFromCache");
  }
  if (clean === "Optimization complete") {
    return t("tuner.candidateLabels.optimizationComplete");
  }
  if (clean === "Generating Fast, Long Context, and Lightweight profiles") {
    return t("tuner.candidateLabels.generatingProfiles");
  }

  let m = clean.match(/^Baseline \((.+)\)$/);
  if (m) {
    return t("tuner.candidateLabels.baseline", { summary: m[1] });
  }
  m = clean.match(/^Imported community config \((.+)\)$/);
  if (m) {
    return t("tuner.candidateLabels.communitySeed", { summary: m[1] });
  }
  m = clean.match(/^Threads:\s*(-t\s+\S+)$/);
  if (m) {
    return t("tuner.candidateLabels.threads", { flag: m[1] });
  }
  m = clean.match(/^GPU layers:\s*(-ngl\s+\S+)$/);
  if (m) {
    return t("tuner.candidateLabels.gpuLayers", { flag: m[1] });
  }
  m = clean.match(/^GPU layers backoff:\s*(-ngl\s+\S+)$/);
  if (m) {
    return t("tuner.candidateLabels.gpuLayersBackoff", { flag: m[1] });
  }
  m = clean.match(/^Host op offload:\s*(\S+)$/);
  if (m) {
    return t("tuner.candidateLabels.noOpOffload", { flag: m[1] });
  }
  m = clean.match(/^Batch size:\s*(-b\s+\S+)$/);
  if (m) {
    return t("tuner.candidateLabels.batchSize", { flag: m[1] });
  }
  m = clean.match(/^Micro-batch size:\s*(-ub\s+\S+)$/);
  if (m) {
    return t("tuner.candidateLabels.ubatchSize", { flag: m[1] });
  }
  m = clean.match(/^Flash Attention:\s*(-fa\s+\S+)$/);
  if (m) {
    return t("tuner.candidateLabels.flashAttn", { flag: m[1] });
  }
  m = clean.match(/^KV Cache:\s*(-ctk\/-ctv\s+\S+)$/);
  if (m) {
    return t("tuner.candidateLabels.kvCache", { flag: m[1] });
  }

  return clean;
}

export function formatTunerWarning(warning: string, t: TFunction): string {
  const clean = sanitizeDisplayText(warning);

  if (
    clean.startsWith("Kept existing complete bench cache entry")
  ) {
    return t("tuner.warningMessages.keptCompleteCache");
  }
  if (
    clean.startsWith("llama.cpp defaults ran out of memory")
  ) {
    return t("tuner.warningMessages.defaultsOomFallback");
  }
  if (
    clean.startsWith("Thermal or power throttling detected during benchmark repetitions")
  ) {
    return t("tuner.warningMessages.throttlingDetected");
  }
  if (
    clean.startsWith(
      "Stopped the running inference server before benchmarking",
    )
  ) {
    return t("tuner.warningMessages.stoppedServerBeforeBench");
  }
  if (
    clean.startsWith("Ignored incompatible tuner checkpoint")
  ) {
    return t("tuner.warningMessages.incompatibleCheckpoint");
  }
  if (
    clean.startsWith("Baseline OOM with default GPU offload")
  ) {
    return t("tuner.warningMessages.baselineOomDefaultGpu");
  }
  if (
    clean.startsWith("Baseline OOM with f16 KV cache")
  ) {
    return t("tuner.warningMessages.baselineOomF16Kv");
  }
  if (
    clean.startsWith(
      "Imported community config did not beat local baseline beyond the 3% noise threshold",
    )
  ) {
    return t("tuner.warningMessages.communitySeedNoise");
  }
  if (
    clean.startsWith(
      "Imported community config was slower than local baseline",
    )
  ) {
    return t("tuner.warningMessages.communitySeedSlower");
  }
  if (
    clean.startsWith(
      "Imported community config matches an already-measured baseline",
    )
  ) {
    return t("tuner.warningMessages.communitySeedDuplicate");
  }

  let m = clean.match(
    /^Time budget \((\d+)s\) reached; finalized using best measured configuration so far\.$/,
  );
  if (m) {
    return t("tuner.warningMessages.budgetReached", { secs: m[1] });
  }

  m = clean.match(
    /^Baseline OOM with -ngl (\d+); retrying baseline with -ngl (\d+)\.$/,
  );
  if (m) {
    return t("tuner.warningMessages.baselineOomNgl", {
      failedNgl: m[1],
      nextNgl: m[2],
    });
  }

  m = clean.match(
    /^Estimated run time \(~(\d+)s for (\d+) steps at ~([0-9.]+)s\/step\) exceeds the (\d+)s time budget; consider passing --budget-secs (\d+)\.$/,
  );
  if (m) {
    return t("tuner.warningMessages.estimatedExceedsBudget", {
      estimatedSecs: m[1],
      steps: m[2],
      stepSecs: m[3],
      budgetSecs: m[4],
      suggestedSecs: m[5],
    });
  }

  m = clean.match(
    /^Estimated run time \(~(\d+)s for (\d+) steps at ~([0-9.]+)s\/step\); adapted default time budget from (\d+)s to (\d+)s\.$/,
  );
  if (m) {
    return t("tuner.warningMessages.adaptedDefaultBudget", {
      estimatedSecs: m[1],
      steps: m[2],
      stepSecs: m[3],
      prevSecs: m[4],
      nextSecs: m[5],
    });
  }

  m = clean.match(
    /^Skipped (\S+) candidate after -ngl 0 because this llama\.cpp build does not advertise it\.$/,
  );
  if (m) {
    return t("tuner.warningMessages.skippedNoOpOffload", { flag: m[1] });
  }

  m = clean.match(
    /^Discarded -ngl (\d+) after out-of-memory error; backing off\.$/,
  );
  if (m) {
    return t("tuner.warningMessages.discardedNglOom", { ngl: m[1] });
  }

  m = clean.match(
    /^Candidate '(.+)' exceeded the (\d+)s per-trial timeout; skipped\.$/,
  );
  if (m) {
    return t("tuner.warningMessages.candidateTrialTimeout", {
      label: formatTunerCandidateLabel(m[1], t),
      secs: m[2],
    });
  }

  m = clean.match(
    /^SpeedIA heuristic baseline exceeded the (\d+)s per-trial timeout; continuing from llama\.cpp defaults\.$/,
  );
  if (m) {
    return t("tuner.warningMessages.baselineTimeoutFallback", { secs: m[1] });
  }

  return clean;
}

export function formatEngineNote(
  note: string | null | undefined,
  code: EngineNoteCode | null | undefined,
  t: TFunction,
): string | null {
  if (code) {
    switch (code.kind) {
      case "retrying_without_mlock":
        return t("engine.notes.retryingWithoutMlock");
      case "auto_restarting":
        return t("engine.notes.autoRestarting", {
          attempt: code.attempt,
          max: code.max_attempts,
        });
      case "idle_unload_suspended_slots_http":
        return t("engine.notes.idleUnloadSuspendedSlotsHttp", {
          code: code.status_code,
        });
      case "unloaded_due_to_inactivity":
        return t("engine.notes.unloadedDueToInactivity");
      case "ollama_preload_failed":
        return t("engine.notes.ollamaPreloadFailed", {
          model: sanitizeDisplayText(code.model),
        });
    }
  }
  if (note && note.trim().length > 0) {
    return sanitizeDisplayText(note);
  }
  return null;
}

export function formatPlanWarning(warning: PlanWarning, t: TFunction): string {
  return t(`planner.warningCodes.${warning.code}`, {
    defaultValue: sanitizeDisplayText(warning.message),
  });
}

export function formatSafetyWarning(
  warning: SafetyWarning,
  t: TFunction,
): string {
  if (warning.code === "directory_permissions_failed") {
    return `${t(`safety.warningCodes.${warning.code}`, {
      defaultValue: sanitizeDisplayText(warning.message),
    })} (${sanitizeDisplayText(warning.message)})`;
  }
  return t(`safety.warningCodes.${warning.code}`, {
    defaultValue: sanitizeDisplayText(warning.message),
  });
}

export function formatHeuristicNote(note: HeuristicNote, t: TFunction): string {
  return t(`heuristics.noteCodes.${note.code}`, {
    defaultValue: sanitizeDisplayText(note.message),
  });
}

/**
 * Translates raw backend or network errors into a clear localized message with
 * cause and suggested action (never displaying raw internal codes alone).
 */
export function formatUserError(rawError: string, t: TFunction): string {
  const clean = sanitizeDisplayText(rawError).trim();
  if (!clean) {
    return t("errors.unexpectedGeneric");
  }
  const lower = clean.toLowerCase();

  if (
    lower.includes("not been accepted") ||
    lower.includes("needs acceptance") ||
    lower.includes("accept the downloaded")
  ) {
    return t("errors.engineNotAccepted");
  }
  if (
    lower.includes("no llama-server") ||
    lower.includes("no engine") ||
    lower.includes("binary not found") ||
    lower.includes("llama-bench") && lower.includes("not found")
  ) {
    return t("errors.engineNotFound");
  }
  if (
    lower.includes("already running") ||
    lower.includes("engine is running") ||
    lower.includes("stop the engine first")
  ) {
    return t("errors.engineAlreadyRunning");
  }
  if (
    lower.includes("tuner is running") ||
    lower.includes("autotune") && lower.includes("running")
  ) {
    return t("errors.tunerAlreadyRunning");
  }
  if (
    lower.includes("permission denied") ||
    lower.includes("access is denied") ||
    lower.includes("os error 5")
  ) {
    return t("errors.permissionDenied", { detail: clean });
  }
  if (
    lower.includes("not a valid gguf") ||
    lower.includes("invalid gguf") ||
    lower.includes("gguf magic")
  ) {
    return t("errors.invalidGgufFile", { detail: clean });
  }
  if (
    lower.includes("cannot find the file") ||
    lower.includes("no such file") ||
    lower.includes("does not exist") ||
    lower.includes("os error 2") ||
    lower.includes("os error 3")
  ) {
    return t("errors.fileOrFolderNotFound", { detail: clean });
  }
  if (
    lower.includes("address already in use") ||
    lower.includes("os error 10048") ||
    lower.includes("port") && lower.includes("in use")
  ) {
    return t("errors.portInUse", { detail: clean });
  }
  if (
    lower.includes("autotuner timed out") ||
    lower.includes("time budget exhausted") ||
    (lower.includes("benchmark") && lower.includes("timed out"))
  ) {
    return t("errors.tunerTimedOut", { detail: clean });
  }
  if (
    lower.includes("dns") ||
    lower.includes("failed to connect") ||
    lower.includes("network") ||
    lower.includes("github") ||
    (lower.includes("timed out") &&
      (lower.includes("release") ||
        lower.includes("download") ||
        lower.includes("http")))
  ) {
    return t("errors.networkUnavailable", { detail: clean });
  }
  if (lower.includes("unknown model_id") || lower.includes("unknown profile_id")) {
    return t("errors.staleWebSelection");
  }
  if (lower.includes("http 401") || lower.includes("unauthorized")) {
    return t("webPanel.sessionExpiredMessage");
  }
  if (lower.includes("http 429") || lower.includes("too many")) {
    return t("webPanel.rateLimitedMessage");
  }

  return t("errors.genericWithDetail", { detail: clean });
}
