import { describe, expect, it } from "vitest";

import appCss from "../App.css?raw";
import appTsx from "../App.tsx?raw";
import advancedParamsTsx from "../components/AdvancedParamsPanel.tsx?raw";
import enginePanelTsx from "../components/EnginePanel.tsx?raw";
import simpleModeTsx from "../components/SimpleModePanel.tsx?raw";
import systemSafetyTsx from "../components/SystemSafetyPanel.tsx?raw";
import tunerPanelTsx from "../components/TunerPanel.tsx?raw";
import {
  compositeRgba,
  contrastRatio,
  getNextRadioIndex,
  getRadioTabIndex,
  parseHexRgb,
  type Rgb,
} from "./a11y";

function extractCssVar(css: string, name: string): string {
  const escaped = name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const match = css.match(new RegExp(`${escaped}\\s*:\\s*([^;]+);`));
  if (!match) {
    throw new Error(`CSS custom property ${name} not found in App.css`);
  }
  return match[1].trim();
}

function parseRgbaCss(value: string): { rgb: Rgb; alpha: number } {
  const match = value.match(
    /^rgba\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)\s*,\s*([0-9.]+)\s*\)$/,
  );
  if (!match) {
    throw new Error(`Expected rgba(...) value, got: ${value}`);
  }
  return {
    rgb: [
      Number.parseInt(match[1], 10),
      Number.parseInt(match[2], 10),
      Number.parseInt(match[3], 10),
    ],
    alpha: Number.parseFloat(match[4]),
  };
}

describe("WAI-ARIA radio group keyboard helpers (H3-14)", () => {
  it("wraps arrow navigation and handles Home/End", () => {
    expect(getNextRadioIndex(0, 3, "ArrowRight")).toBe(1);
    expect(getNextRadioIndex(2, 3, "ArrowDown")).toBe(0);
    expect(getNextRadioIndex(0, 3, "ArrowLeft")).toBe(2);
    expect(getNextRadioIndex(1, 3, "ArrowUp")).toBe(0);
    expect(getNextRadioIndex(2, 3, "Home")).toBe(0);
    expect(getNextRadioIndex(0, 3, "End")).toBe(2);
    expect(getNextRadioIndex(1, 3, "Enter")).toBeNull();
    expect(getNextRadioIndex(0, 0, "ArrowRight")).toBeNull();
  });

  it("assigns roving tabIndex and keeps index 0 reachable when none selected", () => {
    expect(getRadioTabIndex(0, 1)).toBe(-1);
    expect(getRadioTabIndex(1, 1)).toBe(0);
    expect(getRadioTabIndex(2, 1)).toBe(-1);
    expect(getRadioTabIndex(0, -1)).toBe(0);
    expect(getRadioTabIndex(1, -1)).toBe(-1);
  });
});

describe("WCAG 2.1 AA accessibility & contrast invariants (H3-14)", () => {
  it("meets WCAG AA contrast for status badges, muted text, and control borders", () => {
    const bg = parseHexRgb(extractCssVar(appCss, "--bg"));
    const surface = parseHexRgb(extractCssVar(appCss, "--surface"));
    const surfaceAlt = parseHexRgb(extractCssVar(appCss, "--surface-alt"));
    const accentBg = parseRgbaCss(extractCssVar(appCss, "--accent-bg"));
    const activeCard = compositeRgba(accentBg.rgb, accentBg.alpha, surface);

    const errFg = parseHexRgb(extractCssVar(appCss, "--err"));
    const errBg = parseRgbaCss(extractCssVar(appCss, "--err-bg"));
    expect(
      contrastRatio(errFg, compositeRgba(errBg.rgb, errBg.alpha, surface)),
    ).toBeGreaterThanOrEqual(4.5);
    expect(
      contrastRatio(errFg, compositeRgba(errBg.rgb, errBg.alpha, surfaceAlt)),
    ).toBeGreaterThanOrEqual(4.5);
    expect(
      contrastRatio(errFg, compositeRgba(errBg.rgb, errBg.alpha, activeCard)),
    ).toBeGreaterThanOrEqual(4.5);

    const okFg = parseHexRgb(extractCssVar(appCss, "--ok"));
    const okBg = parseRgbaCss(extractCssVar(appCss, "--ok-bg"));
    expect(
      contrastRatio(okFg, compositeRgba(okBg.rgb, okBg.alpha, surface)),
    ).toBeGreaterThanOrEqual(4.5);
    expect(
      contrastRatio(okFg, compositeRgba(okBg.rgb, okBg.alpha, surfaceAlt)),
    ).toBeGreaterThanOrEqual(4.5);
    expect(
      contrastRatio(okFg, compositeRgba(okBg.rgb, okBg.alpha, activeCard)),
    ).toBeGreaterThanOrEqual(4.5);

    const warnFg = parseHexRgb(extractCssVar(appCss, "--warn"));
    const warnBg = parseRgbaCss(extractCssVar(appCss, "--warn-bg"));
    expect(
      contrastRatio(warnFg, compositeRgba(warnBg.rgb, warnBg.alpha, surface)),
    ).toBeGreaterThanOrEqual(4.5);
    expect(
      contrastRatio(warnFg, compositeRgba(warnBg.rgb, warnBg.alpha, surfaceAlt)),
    ).toBeGreaterThanOrEqual(4.5);
    expect(
      contrastRatio(warnFg, compositeRgba(warnBg.rgb, warnBg.alpha, activeCard)),
    ).toBeGreaterThanOrEqual(4.5);

    // WCAG 2.1 SC 1.4.11 Non-text Contrast (>= 3.0:1 for interactive control boundaries)
    const borderControl = parseHexRgb(extractCssVar(appCss, "--border-control"));
    expect(contrastRatio(borderControl, bg)).toBeGreaterThanOrEqual(3.0);
    expect(contrastRatio(borderControl, surface)).toBeGreaterThanOrEqual(3.0);
    expect(contrastRatio(borderControl, surfaceAlt)).toBeGreaterThanOrEqual(3.0);

    // .catalog-param-unsupported must not dim text with opacity: 0.75
    const unsupportedBlock = appCss.match(/\.catalog-param-unsupported\s*\{[^}]*\}/);
    expect(unsupportedBlock).not.toBeNull();
    expect(unsupportedBlock?.[0]).not.toContain("opacity");

    // Checkboxes must define visible :focus-visible styling
    expect(appCss).toContain('input[type="checkbox"]:focus-visible');
  });

  it("synchronizes html[lang] and document.title, fixes heading hierarchy, labels, and scroll containers", () => {
    expect(appTsx).toContain("document.documentElement.lang");
    expect(appTsx).toContain("document.title");

    expect(simpleModeTsx).toContain("getNextRadioIndex");
    expect(simpleModeTsx).toContain("getRadioTabIndex");
    expect(simpleModeTsx).toMatch(/className="command-box"[\s\S]*?tabIndex=\{0\}/);
    expect(simpleModeTsx).toMatch(/className="log-viewer"[\s\S]*?tabIndex=\{0\}/);

    expect(advancedParamsTsx).toContain("aria-describedby=");
    expect(advancedParamsTsx).toMatch(/className="command-box"[\s\S]*?tabIndex=\{0\}/);

    expect(tunerPanelTsx).not.toContain("table-scroll");
    expect(tunerPanelTsx).toContain("diff-table-wrap");
    expect(tunerPanelTsx).toContain("<h2");

    expect(enginePanelTsx).toMatch(/className="log-viewer"[\s\S]*?tabIndex=\{0\}/);

    expect(systemSafetyTsx).toMatch(/className="dry-run-log"[\s\S]*?tabIndex=\{0\}/);
  });
});
