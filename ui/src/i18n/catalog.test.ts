/// <reference types="vite/client" />
import { describe, expect, it } from "vitest";

import catalogRaw from "../../../crates/speedia-core/data/param_catalog.json";
import type { ParamCatalog } from "../types/speedia";
import en from "./locales/en.json";
import es from "./locales/es.json";

describe("parameter catalog bilingual completeness", () => {
  it("requires non-empty English and Spanish labels and descriptions for every parameter and option", () => {
    const catalog = catalogRaw as unknown as ParamCatalog;

    expect(catalog.parameters.length).toBeGreaterThan(0);
    const seenIds = new Set<string>();

    for (const param of catalog.parameters) {
      expect(seenIds.has(param.id), `duplicate parameter id: ${param.id}`).toBe(
        false,
      );
      seenIds.add(param.id);

      expect(
        param.label.en.trim().length,
        `missing en label for ${param.id}`,
      ).toBeGreaterThan(0);
      expect(
        param.label.es.trim().length,
        `missing es label for ${param.id}`,
      ).toBeGreaterThan(0);
      expect(
        param.description.en.trim().length,
        `missing en description for ${param.id}`,
      ).toBeGreaterThan(0);
      expect(
        param.description.es.trim().length,
        `missing es description for ${param.id}`,
      ).toBeGreaterThan(0);

      for (const opt of param.options) {
        expect(
          opt.label.en.trim().length,
          `missing en option label for ${param.id}:${opt.value}`,
        ).toBeGreaterThan(0);
        expect(
          opt.label.es.trim().length,
          `missing es option label for ${param.id}:${opt.value}`,
        ).toBeGreaterThan(0);
      }

      if (param.visible_in_advanced) {
        const categoriesEn = en.catalog.categories as Record<string, string>;
        const categoriesEs = es.catalog.categories as Record<string, string>;
        const risksEn = en.catalog.risk as Record<string, string>;
        const risksEs = es.catalog.risk as Record<string, string>;

        expect(categoriesEn[param.category]).toBeTruthy();
        expect(categoriesEs[param.category]).toBeTruthy();
        expect(risksEn[param.risk]).toBeTruthy();
        expect(risksEs[param.risk]).toBeTruthy();
      }
    }
  });
});
