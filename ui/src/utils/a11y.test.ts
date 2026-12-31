import { describe, expect, it } from "vitest";

import appCssEntry from "../App.css?raw";
import appTsx from "../App.tsx?raw";

const stylePartials = import.meta.glob<string>("../styles/*.css", {
  query: "?raw",
  import: "default",
  eager: true,
});
const appCss = [appCssEntry, ...Object.values(stylePartials)].join("\n");
import advancedParamsTsx from "../components/AdvancedParamsPanel.tsx?raw";
import enginePanelTsx from "../components/EnginePanel.tsx?raw";
import simpleModeEntryTsx from "../components/SimpleModePanel.tsx?raw";
import systemSafetyTsx from "../components/SystemSafetyPanel.tsx?raw";
import tunerPanelTsx from "../components/TunerPanel.tsx?raw";

const simpleModePartials = import.meta.glob<string>(
  "../components/simple/*.tsx",
  {
    query: "?raw",
    import: "default",
    eager: true,
  },
);
const simpleModeTsx = [
  simpleModeEntryTsx,
  ...Object.values(simpleModePartials),
].join("\n");
import {
  contrastRatio,
  getNextRadioIndex,
  getRadioTabIndex,
  parseHexRgb,
} from "./a11y";

function extractBlock(css: string, selectorRegex: RegExp): string {
  const match = css.match(selectorRegex);
  if (!match) {
    throw new Error(`CSS block matching ${selectorRegex} not found in App.css`);
  }
  return match[1];
}

function extractCssVar(block: string, name: string): string {
  const escaped = name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const match = block.match(new RegExp(`${escaped}\\s*:\\s*([^;]+);`));
  if (!match) {
    throw new Error(`CSS custom property ${name} not found in block`);
  }
  return match[1].trim();
}

function assertThemeWcagContrast(block: string, label: string): void {
  const surface = parseHexRgb(extractCssVar(block, "--color-surface"));
  const elevated = parseHexRgb(extractCssVar(block, "--color-surface-elevated"));
  const subtle = parseHexRgb(extractCssVar(block, "--color-surface-subtle"));

  const text = parseHexRgb(extractCssVar(block, "--color-text"));
  const secondary = parseHexRgb(extractCssVar(block, "--color-text-secondary"));
  for (const bg of [surface, elevated, subtle]) {
    expect(contrastRatio(text, bg), `${label}: text`).toBeGreaterThanOrEqual(4.5);
    expect(contrastRatio(secondary, bg), `${label}: secondary`).toBeGreaterThanOrEqual(4.5);
  }

  const accent = parseHexRgb(extractCssVar(block, "--color-accent"));
  const accentContrast = parseHexRgb(extractCssVar(block, "--color-accent-contrast"));
  expect(contrastRatio(accentContrast, accent), `${label}: accent button`).toBeGreaterThanOrEqual(4.5);

  const accentSoftBg = parseHexRgb(extractCssVar(block, "--color-accent-soft"));
  const accentSoftText = parseHexRgb(extractCssVar(block, "--color-accent-soft-text"));
  expect(contrastRatio(accentSoftText, accentSoftBg), `${label}: accent soft`).toBeGreaterThanOrEqual(4.5);

  const okFg = parseHexRgb(extractCssVar(block, "--color-comfortable-text"));
  const okBg = parseHexRgb(extractCssVar(block, "--color-comfortable-bg"));
  expect(contrastRatio(okFg, okBg), `${label}: comfortable`).toBeGreaterThanOrEqual(4.5);

  const warnFg = parseHexRgb(extractCssVar(block, "--color-tight-text"));
  const warnBg = parseHexRgb(extractCssVar(block, "--color-tight-bg"));
  expect(contrastRatio(warnFg, warnBg), `${label}: tight`).toBeGreaterThanOrEqual(4.5);

  const errFg = parseHexRgb(extractCssVar(block, "--color-no-fit-text"));
  const errBg = parseHexRgb(extractCssVar(block, "--color-no-fit-bg"));
  expect(contrastRatio(errFg, errBg), `${label}: no-fit`).toBeGreaterThanOrEqual(4.5);

  // WCAG 2.1 SC 1.4.11 Non-text Contrast (>= 3.0:1 for interactive control boundaries)
  const borderControl = parseHexRgb(extractCssVar(block, "--color-border-strong"));
  for (const bg of [surface, elevated, subtle]) {
    expect(contrastRatio(borderControl, bg), `${label}: border-strong`).toBeGreaterThanOrEqual(3.0);
  }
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
  it("meets WCAG AA contrast in both Light and Dark themes for texts, badges, and control borders", () => {
    const lightBlock = extractBlock(appCss, /:root\s*\{([^}]*)\}/);
    const darkBlock = extractBlock(appCss, /:root\[data-theme="dark"\]\s*\{([^}]*)\}/);

    assertThemeWcagContrast(lightBlock, "light");
    assertThemeWcagContrast(darkBlock, "dark");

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
