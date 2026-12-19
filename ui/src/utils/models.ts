import type { FitStatus, ModelEntry, ModelPerformance } from "../types/speedia";

export type ModelFitFilter = "all" | FitStatus;
export type ModelPerformanceFilter =
  | "all"
  | "measured"
  | "partial"
  | "estimated"
  | "unavailable";
export type ModelSortKey = "name" | "size" | "speed" | "context" | "fit";
export type SortDirection = "asc" | "desc";

export interface ModelFilterState {
  search: string;
  fit: ModelFitFilter;
  quantization: string;
  performance: ModelPerformanceFilter;
}

export function getPerformanceTgSpeed(perf: ModelPerformance): number | null {
  switch (perf.source) {
    case "measured":
    case "measured_other_power_state":
    case "partial":
    case "estimated":
      return Number.isFinite(perf.tg_tokens_per_sec)
        ? perf.tg_tokens_per_sec
        : null;
    case "unavailable":
      return null;
  }
}

export function collectQuantizationOptions(models: ModelEntry[]): string[] {
  const unique = new Set<string>();
  for (const model of models) {
    if (model.quantization_label) {
      unique.add(model.quantization_label);
    }
  }
  return Array.from(unique).sort((a, b) => a.localeCompare(b));
}

export function filterModels(
  models: ModelEntry[],
  filters: ModelFilterState,
): ModelEntry[] {
  const query = filters.search.trim().toLowerCase();
  return models.filter((model) => {
    if (filters.fit !== "all" && model.fit_status !== filters.fit) {
      return false;
    }
    if (
      filters.quantization !== "all" &&
      model.quantization_label !== filters.quantization
    ) {
      return false;
    }
    if (filters.performance !== "all") {
      const matchesPerf =
        filters.performance === "measured"
          ? model.performance.source === "measured" ||
            model.performance.source === "measured_other_power_state"
          : model.performance.source === filters.performance;
      if (!matchesPerf) {
        return false;
      }
    }
    if (query.length > 0) {
      const haystack = [
        model.name,
        model.file_name,
        model.architecture,
        model.quantization_label,
        model.parameter_label ?? "",
      ]
        .join(" ")
        .toLowerCase();
      if (!haystack.includes(query)) {
        return false;
      }
    }
    return true;
  });
}

function fitRank(status: FitStatus): number {
  switch (status) {
    case "fits":
      return 0;
    case "fits_tight":
      return 1;
    case "does_not_fit":
      return 2;
  }
}

export function sortModels(
  models: ModelEntry[],
  sortKey: ModelSortKey,
  direction: SortDirection,
): ModelEntry[] {
  const factor = direction === "asc" ? 1 : -1;
  return [...models].sort((a, b) => {
    let cmp = 0;
    switch (sortKey) {
      case "name":
        cmp = a.name.toLowerCase().localeCompare(b.name.toLowerCase());
        break;
      case "size":
        cmp = a.total_size_bytes - b.total_size_bytes;
        break;
      case "speed": {
        const sa = getPerformanceTgSpeed(a.performance);
        const sb = getPerformanceTgSpeed(b.performance);
        if (sa === null && sb === null) {
          cmp = 0;
        } else if (sa === null) {
          return 1;
        } else if (sb === null) {
          return -1;
        } else {
          cmp = sa - sb;
        }
        break;
      }
      case "context":
        cmp = a.max_context_tokens - b.max_context_tokens;
        break;
      case "fit":
        cmp = fitRank(a.fit_status) - fitRank(b.fit_status);
        break;
    }
    if (cmp !== 0) {
      return cmp * factor;
    }
    return a.name.toLowerCase().localeCompare(b.name.toLowerCase());
  });
}
