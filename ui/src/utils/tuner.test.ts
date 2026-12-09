import { describe, expect, it } from "vitest";

import {
  formatDeltaPercent,
  formatDurationSecs,
  formatTokensPerSec,
} from "./tuner";

describe("tuner formatting helpers", () => {
  it("formats tokens/sec cleanly for low and high rates", () => {
    expect(formatTokensPerSec(24.36)).toBe("24.4");
    expect(formatTokensPerSec(156.8)).toBe("157");
    expect(formatTokensPerSec(null)).toBe("0.0");
  });

  it("formats elapsed seconds as M:SS", () => {
    expect(formatDurationSecs(0)).toBe("0:00");
    expect(formatDurationSecs(65)).toBe("1:05");
    expect(formatDurationSecs(600)).toBe("10:00");
  });

  it("formats signed delta percentages", () => {
    expect(formatDeltaPercent(12.34)).toBe("+12.3%");
    expect(formatDeltaPercent(-4.5)).toBe("-4.5%");
    expect(formatDeltaPercent(0)).toBe("0.0%");
  });
});
