import { describe, expect, it } from "vitest";

import {
  formatBytes,
  formatOllamaRunCommand,
  formatPercent,
  formatQuantization,
  formatTokens,
  isSafeLoopbackEndpoint,
  parseLoopbackPort,
  sanitizeDisplayText,
} from "./format";

describe("format utilities", () => {
  it("formats byte counts into GiB, MiB, KiB, and B", () => {
    expect(formatBytes(0)).toBe("0 B");
    expect(formatBytes(512)).toBe("512 B");
    expect(formatBytes(2048)).toBe("2.0 KiB");
    expect(formatBytes(448 * 1024 * 1024)).toBe("448.0 MiB");
    expect(formatBytes(16 * 1024 * 1024 * 1024)).toBe("16.00 GiB");
  });

  it("formats token counts and percentages cleanly", () => {
    expect(formatTokens(0)).toBe("0");
    expect(formatTokens(4096)).toContain("(4K)");
    expect(formatPercent(8, 10)).toBe("80%");
    expect(formatPercent(5, 0)).toBe("0%");
  });

  it("formats known and unknown quantization values", () => {
    expect(formatQuantization("q4_k_m")).toBe("Q4_K_M");
    expect(formatQuantization({ unknown: { file_type: 99 } })).toBe("UNKNOWN (99)");
    expect(formatQuantization({ unknown: { file_type: null } })).toBe("UNKNOWN");
  });

  it("sanitizes ANSI sequences, BiDi overrides, and non-printable control chars", () => {
    expect(sanitizeDisplayText("\u001b[31merror\u001b[0m\tinfo")).toBe(
      "error\tinfo",
    );
    expect(sanitizeDisplayText("\u001b]0;spoofed\u0007real-line")).toBe(
      "real-line",
    );
    expect(sanitizeDisplayText("model\u202efugg.exe\u0007\n--host 0.0.0.0")).toBe(
      "modelfugg.exe--host 0.0.0.0",
    );
    expect(sanitizeDisplayText("Español · Rápido (8K)")).toBe(
      "Español · Rápido (8K)",
    );
  });

  it("validates strictly HTTP IPv4 loopback endpoints for Chat UI links", () => {
    expect(isSafeLoopbackEndpoint("http://127.0.0.1:8080")).toBe(true);
    expect(isSafeLoopbackEndpoint("http://127.0.0.1:8080/")).toBe(true);
    expect(isSafeLoopbackEndpoint("http://localhost:8080")).toBe(false);
    expect(isSafeLoopbackEndpoint("http://0.0.0.0:8080")).toBe(false);
    expect(isSafeLoopbackEndpoint("https://127.0.0.1:8080")).toBe(false);
    expect(isSafeLoopbackEndpoint("javascript:alert(1)")).toBe(false);
    expect(isSafeLoopbackEndpoint("http://127.0.0.1:0")).toBe(false);
    expect(isSafeLoopbackEndpoint("http://127.0.0.1:70000")).toBe(false);
    expect(isSafeLoopbackEndpoint("http://127.0.0.1:8080/evil")).toBe(false);
    expect(isSafeLoopbackEndpoint(null)).toBe(false);
  });

  it("formats Ollama run commands with OLLAMA_HOST only for non-default ports", () => {
    expect(parseLoopbackPort("http://127.0.0.1:11434")).toBe(11434);
    expect(parseLoopbackPort("http://0.0.0.0:11434")).toBeNull();
    expect(
      formatOllamaRunCommand("http://127.0.0.1:11434", "qwen2.5:3b"),
    ).toBe("ollama run qwen2.5:3b");
    expect(
      formatOllamaRunCommand("http://127.0.0.1:11435", "qwen2.5:3b"),
    ).toBe("OLLAMA_HOST=127.0.0.1:11435 ollama run qwen2.5:3b");
    expect(
      formatOllamaRunCommand("http://127.0.0.1:11435", null, "<modelo>"),
    ).toBe("OLLAMA_HOST=127.0.0.1:11435 ollama run <modelo>");
  });
});
