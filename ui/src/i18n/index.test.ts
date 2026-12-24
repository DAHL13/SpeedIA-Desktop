import { describe, expect, it } from "vitest";

import i18n from "./index";
import en from "./locales/en.json";
import es from "./locales/es.json";

function flattenKeys(
  obj: Record<string, unknown>,
  prefix = "",
): Array<[string, string]> {
  const entries: Array<[string, string]> = [];
  for (const [key, value] of Object.entries(obj)) {
    const path = prefix ? `${prefix}.${key}` : key;
    if (typeof value === "string") {
      entries.push([path, value]);
    } else if (value && typeof value === "object" && !Array.isArray(value)) {
      entries.push(...flattenKeys(value as Record<string, unknown>, path));
    }
  }
  return entries.sort(([a], [b]) => a.localeCompare(b));
}

function extractPlaceholders(value: string): string[] {
  return [...value.matchAll(/\{\{(\w+)\}\}/g)]
    .map((m) => m[1])
    .sort();
}

describe("i18n configuration", () => {
  it("keeps identical non-empty translation keys and placeholders in en and es", () => {
    const enEntries = flattenKeys(en);
    const esEntries = flattenKeys(es);

    expect(enEntries.map(([key]) => key)).toEqual(esEntries.map(([key]) => key));

    for (let i = 0; i < enEntries.length; i++) {
      const [key, enVal] = enEntries[i];
      const [, esVal] = esEntries[i];
      expect(enVal.trim().length, `empty en translation for ${key}`).toBeGreaterThan(0);
      expect(esVal.trim().length, `empty es translation for ${key}`).toBeGreaterThan(0);
      expect(
        extractPlaceholders(esVal),
        `placeholder mismatch for ${key}`,
      ).toEqual(extractPlaceholders(enVal));
    }
  });

  it("describes memory_lock_skipped_tight accurately (exceeds 70% usage / headroom below 30%)", () => {
    const enMsg = en.heuristics.noteCodes.memory_lock_skipped_tight;
    const esMsg = es.heuristics.noteCodes.memory_lock_skipped_tight;
    expect(enMsg).not.toContain("headroom is below 70%");
    expect(enMsg).toContain("30%");
    expect(esMsg).not.toContain("menor al 70");
    expect(esMsg).toContain("30");
  });

  it("switches languages cleanly between en and es", async () => {
    await i18n.changeLanguage("en");
    expect(i18n.t("app.subtitle")).toBe("Local AI Tuner & Launcher");

    await i18n.changeLanguage("es");
    expect(i18n.t("app.subtitle")).toBe("Optimizador y lanzador de IA local");
  });

  it("H6-08: keeps cross-platform UI strings free of hardcoded Windows/.exe/C:\\ references", () => {
    const keysToCheck = [
      "errors.engineNotFound",
      "model.pathPlaceholder",
      "engine.customPathPlaceholder",
      "recovery.corruptMessage",
      "recovery.dryRunMessage",
      "safety.description",
      "safety.activeBannerPowerModifiedNote",
      "safety.dryRunLabel",
      "simple.browseEngineAction",
    ];
    for (const [langName, dict] of [
      ["en", en],
      ["es", es],
    ] as const) {
      const flat = new Map(flattenKeys(dict));
      for (const key of keysToCheck) {
        const value = flat.get(key) ?? "";
        expect(value, `${langName}:${key}`).not.toContain("Windows");
        expect(value, `${langName}:${key}`).not.toContain("llama-server.exe");
        expect(value, `${langName}:${key}`).not.toContain("C:\\");
      }
    }
  });
});
