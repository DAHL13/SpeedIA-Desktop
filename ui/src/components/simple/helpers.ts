import type { TFunction } from "i18next";

import type {
  EngineStatus,
  FitStatus,
  ResolvedProfile,
  SizeFitEstimate,
} from "../../types/speedia";
import { sanitizeDisplayText } from "../../utils/format";

export function sizeFitBadgeClass(estimate: SizeFitEstimate): string {
  switch (estimate) {
    case "fits":
      return "badge badge-ok";
    case "fits_tight":
      return "badge badge-warn";
    case "does_not_fit":
      return "badge badge-err";
    case "unknown":
      return "badge badge-neutral";
  }
}

export function sizeFitLabelKey(estimate: SizeFitEstimate): string {
  switch (estimate) {
    case "fits":
      return "ollama.sizeEstimateFits";
    case "fits_tight":
      return "ollama.sizeEstimateTight";
    case "does_not_fit":
      return "ollama.sizeEstimateDoesNotFit";
    case "unknown":
      return "ollama.sizeEstimateUnknown";
  }
}

export function statusBadgeClass(status: EngineStatus): string {
  switch (status.state) {
    case "running":
      return "badge badge-ok";
    case "starting":
    case "unhealthy":
      return "badge badge-warn";
    case "failed":
      return "badge badge-err";
    case "stopped":
      return "badge badge-neutral";
  }
}

export function fitBadgeClass(status: FitStatus): string {
  switch (status) {
    case "fits":
      return "badge badge-ok";
    case "fits_tight":
      return "badge badge-warn";
    case "does_not_fit":
      return "badge badge-err";
  }
}

export function getProfileTitle(entry: ResolvedProfile, t: TFunction): string {
  return sanitizeDisplayText(
    entry.profile.builtin
      ? t(`profiles.builtinNames.${entry.profile.goal}`, {
          defaultValue: entry.profile.name,
        })
      : entry.profile.name,
  );
}

export function getProfileDesc(entry: ResolvedProfile, t: TFunction): string {
  return sanitizeDisplayText(
    entry.profile.builtin
      ? t(`profiles.builtinDescriptions.${entry.profile.goal}`, {
          defaultValue: entry.profile.description ?? "",
        })
      : (entry.profile.description ?? t("profiles.customDescription")),
  );
}
