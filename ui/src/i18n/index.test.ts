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

describe("i18n configuration", () => {
  it("keeps identical non-empty translation keys in en and es", () => {
    const enEntries = flattenKeys(en);
    const esEntries = flattenKeys(es);

    expect(enEntries.map(([key]) => key)).toEqual(esEntries.map(([key]) => key));

    for (const [key, value] of [...enEntries, ...esEntries]) {
      expect(value.trim().length, `empty translation for ${key}`).toBeGreaterThan(0);
    }
  });

  it("switches languages cleanly between en and es", async () => {
    await i18n.changeLanguage("en");
    expect(i18n.t("app.subtitle")).toBe("Local AI Tuner & Launcher");

    await i18n.changeLanguage("es");
    expect(i18n.t("app.subtitle")).toBe("Optimizador y lanzador de IA local");
  });
});
