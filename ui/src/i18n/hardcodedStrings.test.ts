/// <reference types="vite/client" />
import { describe, expect, it } from "vitest";

import en from "./locales/en.json";
import es from "./locales/es.json";

const ALL_TSX_SOURCES = import.meta.glob<string>("../**/*.tsx", {
  query: "?raw",
  import: "default",
  eager: true,
});

const USER_VISIBLE_ATTRS = new Set([
  "aria-label",
  "placeholder",
  "title",
  "alt",
]);

function containsProseLetters(text: string): boolean {
  const trimmed = text.trim();
  if (!trimmed) {
    return false;
  }
  return /\p{L}/u.test(trimmed);
}

function lineNumberAt(src: string, offset: number): number {
  let line = 1;
  for (let i = 0; i < offset && i < src.length; i++) {
    if (src[i] === "\n") line++;
  }
  return line;
}

/**
 * Lightweight JSX scanner for TSX source files:
 * - Parses balanced `{ ... }` expressions (skipping strings and comments) so JS code is ignored
 * - Inspects every JSX opening tag for hardcoded visible attributes (`aria-label`, `placeholder`, `title`, `alt`)
 * - Inspects JSX text nodes between tags for hardcoded alphabetic prose not routed through `t(...)`
 */
function findHardcodedStringsInTsx(fileName: string, src: string): string[] {
  const findings: string[] = [];
  const len = src.length;

  function skipString(i: number): number {
    const quote = src[i];
    i++;
    while (i < len) {
      if (src[i] === "\\") {
        i += 2;
        continue;
      }
      if (src[i] === quote) {
        return i + 1;
      }
      i++;
    }
    return len;
  }

  function skipLineComment(i: number): number {
    while (i < len && src[i] !== "\n") i++;
    return i;
  }

  function skipBlockComment(i: number): number {
    i += 2;
    while (i + 1 < len && !(src[i] === "*" && src[i + 1] === "/")) i++;
    return Math.min(len, i + 2);
  }

  function skipJsExpression(start: number): number {
    // Assumes src[start] === '{'; scans until matching '}' while recursively inspecting nested JSX.
    let i = start + 1;
    let depth = 1;
    while (i < len && depth > 0) {
      const ch = src[i];
      if (ch === "'" || ch === '"' || ch === "`") {
        i = skipString(i);
        continue;
      }
      if (ch === "/" && src[i + 1] === "/") {
        i = skipLineComment(i);
        continue;
      }
      if (ch === "/" && src[i + 1] === "*") {
        i = skipBlockComment(i);
        continue;
      }
      if (ch === "{") {
        depth++;
        i++;
        continue;
      }
      if (ch === "}") {
        depth--;
        i++;
        continue;
      }
      if (ch === "<") {
        const nextIdx = tryScanJsxElement(i, false);
        if (nextIdx !== null) {
          i = nextIdx;
          continue;
        }
      }
      i++;
    }
    return i;
  }

  function isTagStart(i: number, inJsxChildren: boolean): boolean {
    if (src[i] !== "<") return false;
    const next = src[i + 1];
    if (!(next === ">" || (next !== undefined && /[A-Za-z]/.test(next)))) {
      return false;
    }
    if (inJsxChildren) {
      return true;
    }
    // Outside JSX children, avoid mistaking TypeScript generics or comparisons for JSX.
    let prev = i - 1;
    while (prev >= 0 && /\s/.test(src[prev])) prev--;
    if (prev >= 0) {
      const prevCh = src[prev];
      if (/[A-Za-z0-9_$)\]}]/.test(prevCh)) {
        const tail = src.slice(Math.max(0, prev - 6), prev + 1);
        if (!/(?:^|[^A-Za-z0-9_$])return$/.test(tail)) {
          return false;
        }
      }
    }
    return true;
  }

  function tryScanJsxElement(
    start: number,
    inJsxChildren: boolean,
  ): number | null {
    if (!isTagStart(start, inJsxChildren)) {
      return null;
    }
    let i = start + 1;
    // Fragment `<>`
    let tagName = "";
    if (src[i] === ">") {
      i++;
    } else {
      const nameStart = i;
      while (i < len && /[A-Za-z0-9_.-]/.test(src[i])) i++;
      tagName = src.slice(nameStart, i);
      if (!tagName) return null;

      // Scan attributes until '>' or '/>'
      let selfClosing = false;
      while (i < len) {
        while (i < len && /\s/.test(src[i])) i++;
        if (src[i] === "/" && src[i + 1] === ">") {
          selfClosing = true;
          i += 2;
          break;
        }
        if (src[i] === ">") {
          i++;
          break;
        }
        if (src[i] === "{") {
          i = skipJsExpression(i);
          continue;
        }
        const attrStart = i;
        while (i < len && /[A-Za-z0-9_:-]/.test(src[i])) i++;
        const attrName = src.slice(attrStart, i);
        if (!attrName) {
          // Not actually JSX (e.g., generic type syntax)
          return null;
        }
        while (i < len && /\s/.test(src[i])) i++;
        if (src[i] === "=") {
          i++;
          while (i < len && /\s/.test(src[i])) i++;
          if (src[i] === '"' || src[i] === "'") {
            const valStart = i + 1;
            const afterStr = skipString(i);
            const rawVal = src.slice(valStart, afterStr - 1);
            if (
              USER_VISIBLE_ATTRS.has(attrName) &&
              containsProseLetters(rawVal)
            ) {
              findings.push(
                `${fileName}:${lineNumberAt(src, attrStart)} hardcoded ${attrName}="${rawVal}"`,
              );
            }
            i = afterStr;
          } else if (src[i] === "{") {
            const exprStart = i;
            const afterExpr = skipJsExpression(i);
            if (USER_VISIBLE_ATTRS.has(attrName)) {
              const inner = src.slice(exprStart + 1, afterExpr - 1).trim();
              const litMatch = inner.match(/^(['"`])([^'"`]+)\1$/);
              if (litMatch && containsProseLetters(litMatch[2])) {
                findings.push(
                  `${fileName}:${lineNumberAt(src, attrStart)} hardcoded ${attrName}={${inner}}`,
                );
              }
            }
            i = afterExpr;
          } else {
            return null;
          }
        }
      }
      if (selfClosing) {
        return i;
      }
    }

    // Scan children until matching closing tag `</tagName>` or `</>`
    while (i < len) {
      if (src[i] === "<" && src[i + 1] === "/") {
        const closeStart = i + 2;
        let j = closeStart;
        while (j < len && /[A-Za-z0-9_.-]/.test(src[j])) j++;
        while (j < len && /\s/.test(src[j])) j++;
        if (src[j] === ">") {
          return j + 1;
        }
      }
      if (src[i] === "{") {
        i = skipJsExpression(i);
        continue;
      }
      if (src[i] === "<") {
        const childEnd = tryScanJsxElement(i, true);
        if (childEnd !== null) {
          i = childEnd;
          continue;
        }
        // Stray '<' that is not a JSX tag: advance past it so the loop always makes progress.
        i++;
        continue;
      }
      const textStart = i;
      while (i < len && src[i] !== "<" && src[i] !== "{") i++;
      if (i === textStart) {
        i++;
        continue;
      }
      const text = src.slice(textStart, i);
      if (containsProseLetters(text)) {
        findings.push(
          `${fileName}:${lineNumberAt(src, textStart)} hardcoded JSX text: "${text.trim()}"`,
        );
      }
    }
    return i;
  }

  let i = 0;
  while (i < len) {
    const ch = src[i];
    if (ch === "'" || ch === '"' || ch === "`") {
      i = skipString(i);
      continue;
    }
    if (ch === "/" && src[i + 1] === "/") {
      i = skipLineComment(i);
      continue;
    }
    if (ch === "/" && src[i + 1] === "*") {
      i = skipBlockComment(i);
      continue;
    }
    if (ch === "<") {
      const jsxEnd = tryScanJsxElement(i, false);
      if (jsxEnd !== null) {
        i = jsxEnd;
        continue;
      }
    }
    i++;
  }

  return findings;
}

describe("hardcoded visible UI strings & core warning code i18n coverage", () => {
  it("scanner detects hardcoded JSX text and visible attributes while accepting localized calls", () => {
    const badSample = `
      export function Bad() {
        return (
          <section aria-label="Raw label">
            <p>Untranslated sentence</p>
            <input placeholder={"Raw placeholder"} />
            {/* JSX comment before child tag */}
            <span>{t("ok.key")}</span>{" "}
            <span>Hardcoded after expr</span>
          </section>
        );
      }
    `;
    const findings = findHardcodedStringsInTsx("Bad.tsx", badSample);
    expect(findings).toHaveLength(4);
    expect(findings[0]).toContain("aria-label");
    expect(findings[1]).toContain("Untranslated sentence");
    expect(findings[2]).toContain("placeholder");
    expect(findings[3]).toContain("Hardcoded after expr");
  });

  it("finds zero untranslated hardcoded JSX texts or visible attributes in production .tsx components", () => {
    const prodEntries = Object.entries(ALL_TSX_SOURCES)
      .filter(([filePath]) => !filePath.endsWith(".test.tsx"))
      .sort(([a], [b]) => a.localeCompare(b));

    expect(prodEntries.length).toBeGreaterThanOrEqual(8);

    const allFindings = prodEntries.flatMap(([filePath, source]) =>
      findHardcodedStringsInTsx(filePath, source),
    );
    expect(allFindings).toEqual([]);
  });

  it("provides localized en and es texts for every backend warning, error, and note code", () => {
    const expectedCodeMaps: Array<{
      enObj: Record<string, string>;
      esObj: Record<string, string>;
      codes: string[];
    }> = [
      {
        enObj: en.planner.warningCodes,
        esObj: es.planner.warningCodes,
        codes: [
          "kv_estimate_is_upper_bound",
          "sliding_window_reduces_actual_kv",
          "integrated_gpu_shared_memory",
          "available_ram_unknown_fallback",
          "split_model_incomplete",
          "tight_memory_headroom",
          "does_not_fit",
        ],
      },
      {
        enObj: en.safety.warningCodes,
        esObj: es.safety.warningCodes,
        codes: [
          "power_plan_missing",
          "power_plan_skipped_on_battery",
          "power_plan_unsupported",
          "power_plan_already_optimal",
          "power_plan_switch_failed",
          "power_plan_restore_failed",
          "process_priority_unsupported",
          "process_priority_failed",
          "mlock_fallback",
          "recovery_skipped_active_engine",
          "dry_run_simulated",
          "directory_permissions_failed",
        ],
      },
      {
        enObj: en.heuristics.noteCodes,
        esObj: es.heuristics.noteCodes,
        codes: [
          "battery_threads_reduced",
          "context_capped_by_planner",
          "context_capped_by_model",
          "flash_attn_unsupported",
          "memory_lock_enabled",
          "memory_lock_skipped_tight",
          "moe_cpu_offload_enabled",
          "model_does_not_fit",
          "lightweight_reduced_threads",
        ],
      },
      {
        enObj: en.models.folderErrorCodes,
        esObj: es.models.folderErrorCodes,
        codes: [
          "not_found",
          "not_directory",
          "permission_denied",
          "symlink_rejected",
          "invalid_path",
          "read_failed",
        ],
      },
      {
        enObj: en.models.estimateUnavailable,
        esObj: es.models.estimateUnavailable,
        codes: [
          "unknown_ram_bandwidth",
          "unknown_moe_active_experts",
          "zero_model_size",
          "dedicated_gpu_offload",
        ],
      },
      {
        enObj: en.engine.omittedReasons,
        esObj: es.engine.omittedReasons,
        codes: [
          "unsupported_by_build",
          "boolean_flash_attn_only",
          "not_supported_by_ollama",
        ],
      },
      {
        enObj: en.hardware.gpuNoteCodes,
        esObj: es.hardware.gpuNoteCodes,
        codes: [
          "os_api_fallback",
          "engine_reported_no_gpus",
          "probe_and_os_failed",
        ],
      },
      {
        enObj: en.telemetry.unavailableReasons,
        esObj: es.telemetry.unavailableReasons,
        codes: [
          "engine_not_running",
          "metrics_unsupported_by_build",
          "metrics_endpoint_error",
          "gpu_telemetry_unavailable",
          "gpu_temperature_unavailable",
          "system_temperature_unavailable",
          "platform_unsupported",
        ],
      },
    ];

    for (const group of expectedCodeMaps) {
      for (const code of group.codes) {
        expect(
          group.enObj[code]?.trim().length,
          `en missing ${code}`,
        ).toBeGreaterThan(0);
        expect(
          group.esObj[code]?.trim().length,
          `es missing ${code}`,
        ).toBeGreaterThan(0);
      }
    }
  });
});
