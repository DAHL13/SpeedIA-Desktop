/**
 * Accessibility helpers for WAI-ARIA keyboard patterns and WCAG contrast checks.
 */

export type RadioKey =
  | "ArrowRight"
  | "ArrowDown"
  | "ArrowLeft"
  | "ArrowUp"
  | "Home"
  | "End";

/**
 * Computes the next active index for a WAI-ARIA Radio Group keyboard event.
 * Returns `null` if the pressed key is not a radio navigation key or `count <= 0`.
 */
export function getNextRadioIndex(
  currentIndex: number,
  count: number,
  key: string,
): number | null {
  if (count <= 0) return null;
  switch (key) {
    case "ArrowRight":
    case "ArrowDown":
      return (currentIndex + 1) % count;
    case "ArrowLeft":
    case "ArrowUp":
      return (currentIndex - 1 + count) % count;
    case "Home":
      return 0;
    case "End":
      return count - 1;
    default:
      return null;
  }
}

/**
 * Computes the roving `tabIndex` (`0` or `-1`) for a radio option inside a radiogroup.
 * If none of the radio items in the group is currently selected (`selectedIndex < 0`),
 * the first item (`index === 0`) receives `tabIndex={0}` so the group stays keyboard-reachable.
 */
export function getRadioTabIndex(
  index: number,
  selectedIndex: number,
): 0 | -1 {
  if (selectedIndex >= 0) {
    return index === selectedIndex ? 0 : -1;
  }
  return index === 0 ? 0 : -1;
}

export type Rgb = readonly [number, number, number];

export function parseHexRgb(hex: string): Rgb {
  const clean = hex.trim().replace(/^#/, "");
  if (!/^[0-9a-fA-F]{6}$/.test(clean)) {
    throw new Error(`Invalid 6-digit hex color: ${hex}`);
  }
  return [
    Number.parseInt(clean.slice(0, 2), 16),
    Number.parseInt(clean.slice(2, 4), 16),
    Number.parseInt(clean.slice(4, 6), 16),
  ];
}

export function compositeRgba(fg: Rgb, alpha: number, bg: Rgb): Rgb {
  return [
    Math.round(fg[0] * alpha + bg[0] * (1 - alpha)),
    Math.round(fg[1] * alpha + bg[1] * (1 - alpha)),
    Math.round(fg[2] * alpha + bg[2] * (1 - alpha)),
  ];
}

export function relativeLuminance([r, g, b]: Rgb): number {
  const linear = (channel: number): number => {
    const s = channel / 255;
    return s <= 0.03928 ? s / 12.92 : Math.pow((s + 0.055) / 1.055, 2.4);
  };
  return 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b);
}

export function contrastRatio(c1: Rgb, c2: Rgb): number {
  const l1 = relativeLuminance(c1);
  const l2 = relativeLuminance(c2);
  const lighter = Math.max(l1, l2);
  const darker = Math.min(l1, l2);
  return (lighter + 0.05) / (darker + 0.05);
}
