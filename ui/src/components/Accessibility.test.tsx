// @vitest-environment jsdom
/// <reference types="vite/client" />
import "@testing-library/jest-dom/vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import axe from "axe-core";
import { I18nextProvider } from "react-i18next";
import { afterEach, describe, expect, it, vi } from "vitest";

import appCssEntry from "../App.css?raw";

const stylePartials = import.meta.glob<string>("../styles/*.css", {
  query: "?raw",
  import: "default",
  eager: true,
});
const appCssRaw = [appCssEntry, ...Object.values(stylePartials)].join("\n");

import {
  WebSessionExpiredError,
  type WebPanelStatusSnapshot,
  type WebPanelTransport,
  type WebSessionResponse,
} from "../api/types";
import i18n from "../i18n";
import type {
  EngineConfig,
  EngineRuntimeSnapshot,
  HardwareFingerprint,
  ModelScanResult,
  ParamCatalog,
  PlanModelResponse,
  ProfileCatalogResponse,
  SystemSafetySnapshot,
  TelemetrySample,
} from "../types/speedia";
import { AdvancedParamsPanel } from "./AdvancedParamsPanel";
import { EnginePanel } from "./EnginePanel";
import { FirstRunWizard } from "./FirstRunWizard";
import { ModelExplorerPanel } from "./ModelExplorerPanel";
import { SimpleModePanel } from "./SimpleModePanel";
import { SystemSafetyPanel } from "./SystemSafetyPanel";
import { TelemetryPanel } from "./TelemetryPanel";
import { TunerPanel } from "./TunerPanel";
import { AdvancedModeDialog } from "./ui/AdvancedModeDialog";
import { HeaderMenu } from "./ui/HeaderMenu";
import { ShareBenchReportDialog } from "./ui/ShareBenchReportDialog";
import { WebPanelSettingsPanel } from "./WebPanelSettingsPanel";
import { WebPanelView } from "./WebPanelView";

afterEach(() => {
  cleanup();
});

async function expectNoAxeViolations(container: HTMLElement) {
  const results = await axe.run(container, {
    rules: {
      // jsdom does not compute CSS background paint; contrast is verified separately from App.css tokens.
      "color-contrast": { enabled: false },
    },
  });
  expect(results.violations).toEqual([]);
}

function relativeLuminance(hex: string): number {
  const clean = hex.replace("#", "");
  const r = Number.parseInt(clean.slice(0, 2), 16) / 255;
  const g = Number.parseInt(clean.slice(2, 4), 16) / 255;
  const b = Number.parseInt(clean.slice(4, 6), 16) / 255;
  const lin = (c: number) =>
    c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  return 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b);
}

function contrastRatio(fgHex: string, bgHex: string): number {
  const l1 = relativeLuminance(fgHex);
  const l2 = relativeLuminance(bgHex);
  const lighter = Math.max(l1, l2);
  const darker = Math.min(l1, l2);
  return (lighter + 0.05) / (darker + 0.05);
}

const SAMPLE_HW: HardwareFingerprint = {
  schema: "speedia.hardware.v1",
  cpu: {
    model: { status: "known", value: "AMD Ryzen 5 7530U" },
    arch: "x86_64",
    physical_cores: { status: "known", value: 6 },
    logical_cores: { status: "known", value: 12 },
    instruction_sets: ["avx2"],
  },
  ram: {
    total_bytes: { status: "known", value: 32 * 1024 ** 3 },
    available_bytes: { status: "known", value: 22 * 1024 ** 3 },
    speed_mts: { status: "known", value: 3200 },
    channels: { status: "known", value: 2 },
    memory_type: { status: "known", value: "DDR4" },
    module_count: { status: "known", value: 2 },
  },
  gpus: [
    {
      name: "AMD Radeon Graphics",
      vendor: "AMD",
      kind: "integrated",
      vram_total_bytes: { status: "known", value: 512 * 1024 ** 2 },
      vram_free_bytes: { status: "unknown", reason: "unavailable" },
      shared_memory_bytes: { status: "known", value: 16 * 1024 ** 3 },
      backend: { status: "known", value: "vulkan" },
      engine_device_id: "Vulkan0",
      source: "merged",
    },
  ],
  gpu_detection_note: null,
  os: {
    family: "windows",
    name: { status: "known", value: "Windows 11" },
    version: { status: "known", value: "26300" },
  },
  power: { status: "known", value: "ac" },
};

const SAMPLE_CONFIG: EngineConfig = {
  schema: "speedia.engine_config.v1",
  model_path: "C:\\models\\demo.gguf",
  host: "127.0.0.1",
  port: 8080,
  threads: 6,
  gpu_layers: 0,
  ctx_size: 4096,
  batch_size: 2048,
  ubatch_size: 512,
  flash_attn: "on",
  cache_type_k: null,
  cache_type_v: null,
  no_mmap: false,
  mlock: false,
  cpu_moe: false,
  n_cpu_moe: null,
  override_tensors: [],
};

const SAMPLE_PROFILES: ProfileCatalogResponse = {
  active_profile_id: "builtin:fast",
  supported_flags: null,
  hardware: SAMPLE_HW,
  model: null,
  profiles: [
    {
      profile: {
        schema: "speedia.profile.v1",
        id: "builtin:fast",
        name: "Fast",
        goal: "fast",
        description: null,
        builtin: true,
        config: SAMPLE_CONFIG,
        bench_result: null,
        updated_at_unix_ms: 1,
      },
      plan: null,
      notes: [],
    },
    {
      profile: {
        schema: "speedia.profile.v1",
        id: "builtin:long_context",
        name: "Long Context",
        goal: "long_context",
        description: null,
        builtin: true,
        config: { ...SAMPLE_CONFIG, ctx_size: 16384 },
        bench_result: null,
        updated_at_unix_ms: 1,
      },
      plan: null,
      notes: [],
    },
    {
      profile: {
        schema: "speedia.profile.v1",
        id: "builtin:lightweight",
        name: "Lightweight",
        goal: "lightweight",
        description: null,
        builtin: true,
        config: { ...SAMPLE_CONFIG, ctx_size: 2048, threads: 4 },
        bench_result: null,
        updated_at_unix_ms: 1,
      },
      plan: null,
      notes: [],
    },
  ],
};

const SAMPLE_CATALOG: ParamCatalog = {
  schema: "speedia.param_catalog.v1",
  parameters: [
    {
      id: "threads",
      flag: "-t",
      aliases: ["--threads"],
      param_type: "integer",
      category: "compute",
      risk: "safe",
      nullable: true,
      default: null,
      benchmarked: true,
      visible_in_advanced: true,
      label: { en: "CPU Threads", es: "Hilos de CPU" },
      description: {
        en: "Number of CPU threads used during token generation.",
        es: "Número de hilos de CPU usados durante la generación.",
      },
      range: { min: 1, max: 128, step: 1 },
      options: [],
    },
    {
      id: "mlock",
      flag: "--mlock",
      aliases: [],
      param_type: "boolean",
      category: "memory",
      risk: "advanced",
      nullable: false,
      default: false,
      benchmarked: false,
      visible_in_advanced: true,
      label: { en: "Memory Lock", es: "Bloquear en RAM" },
      description: {
        en: "Keep model pinned in RAM.",
        es: "Mantiene el modelo fijado en RAM.",
      },
      range: null,
      options: [],
    },
  ],
};

const SAMPLE_SCAN: ModelScanResult = {
  folders: ["C:\\models"],
  models: [
    {
      path: "C:\\models\\demo.gguf",
      folder: "C:\\models",
      name: "Demo 3B",
      file_name: "demo.gguf",
      total_size_bytes: 2 * 1024 ** 3,
      fast_hash: "abc123",
      architecture: "llama",
      quantization: "q4_k_m",
      quantization_label: "Q4_K_M",
      parameter_label: "3B",
      architecture_kind: { kind: "dense" },
      max_context_tokens: 8192,
      fit_max_context_tokens: 8192,
      multipart: { status: "single_file" },
      fit_status: "fits",
      fits: true,
      performance: {
        source: "measured",
        tg_tokens_per_sec: 20.4,
        pp_tokens_per_sec: 126.5,
        goal: "fast",
      },
      modified_unix_secs: 1000,
    },
  ],
  folder_errors: [],
  warnings: [],
  scanned_files: 1,
  cancelled: false,
  timed_out: false,
  truncated_file_limit: false,
  scanned_at_unix_ms: 1000,
};

const SAMPLE_PLANNER_RESULT: PlanModelResponse = {
  hardware: SAMPLE_HW,
  model: {
    schema: "speedia.model.v1",
    path: "C:\\models\\large.gguf",
    file_size_bytes: 24 * 1024 ** 3,
    fast_hash: "deadbeef",
    metadata: {
      version: 3,
      tensor_count: 100,
      metadata_kv_count: 20,
      architecture: "llama",
      name: "Large 30B",
      file_type: 15,
      quantization: "q4_k_m",
      quantization_version: 2,
      n_layer: 48,
      n_embd: 4096,
      n_head: 32,
      n_head_kv: 8,
      key_length: 128,
      value_length: 128,
      context_length: 32768,
      sliding_window: null,
      expert_count: null,
      expert_used_count: null,
    },
  },
  plan: {
    schema: "speedia.memory_plan.v1",
    fits: false,
    status: "does_not_fit",
    target_ctx: 4096,
    max_context_tokens: 2048,
    kv_cache_type: "f16",
    kv_is_upper_bound: true,
    ram: {
      total_bytes: 32 * 1024 ** 3,
      available_bytes: 22 * 1024 ** 3,
      budget_bytes: 19.8 * 1024 ** 3,
      os_reserve_bytes: 2 * 1024 ** 3,
      model_weights_bytes: 24 * 1024 ** 3,
      kv_cache_bytes: 512 * 1024 ** 2,
      compute_buffers_bytes: 512 * 1024 ** 2,
      required_bytes: 27 * 1024 ** 3,
      fits: false,
    },
    vram: null,
    recommendations: {
      suggested_mmap: true,
      suggested_mlock: false,
      suggested_gpu_layers: 0,
      suggested_cpu_moe: false,
    },
    warnings: [
      {
        code: "does_not_fit",
        message: "Estimated footprint exceeds safe budget.",
      },
    ],
    alternatives: [
      {
        kind: "lower_quantization",
        label: "Use a Q3_K_M quantization",
        fits: true,
        target_ctx: 4096,
        kv_cache_type: "f16",
        gpu_layers: 0,
        cpu_moe: false,
        quantization: "Q3_K_M",
        estimated_ram_required_bytes: 16 * 1024 ** 3,
        estimated_vram_required_bytes: null,
      },
    ],
  },
};

const SAMPLE_TELEMETRY: TelemetrySample = {
  timestamp_unix_ms: 1700000000000,
  engine_status: { state: "running", pid: 4321, endpoint: "http://127.0.0.1:8080" },
  engine_pid: 4321,
  system_cpu_percent: { status: "known", value: 42.5 },
  system_ram_used_bytes: { status: "known", value: 12 * 1024 ** 3 },
  system_ram_total_bytes: { status: "known", value: 32 * 1024 ** 3 },
  engine_cpu_percent: 38.0,
  engine_ram_bytes: 4 * 1024 ** 3,
  tokens_per_sec: { status: "known", value: 18.4 },
  prompt_tokens_per_sec: { status: "known", value: 120.2 },
  requests_processing: 1,
  hardware: {
    gpu_name: "AMD Radeon",
    gpu_utilization_percent: { status: "known", value: 25.0 },
    gpu_vram_used_bytes: { status: "unknown", reason: "unavailable" },
    gpu_vram_total_bytes: { status: "unknown", reason: "unavailable" },
    gpu_temperature_celsius: { status: "unknown", reason: "unavailable" },
    system_temperature_celsius: { status: "known", value: 54.2 },
    gpu_source: "PDH",
    temperature_source: "ACPI",
  },
};

const SAMPLE_ENGINE_SNAPSHOT: EngineRuntimeSnapshot = {
  status: { state: "running", pid: 4321, endpoint: "http://127.0.0.1:8080" },
  binary_path: "C:\\engines\\llama-server.exe",
  active_model: "C:\\models\\demo.gguf",
  endpoint: "http://127.0.0.1:8080",
  pid: 4321,
  command_args: ["llama-server.exe", "-m", "demo.gguf"],
  command_line: "llama-server.exe -m demo.gguf",
  omitted_flags: [],
  restart_attempts: 0,
  max_restart_attempts: 2,
  auto_restart_enabled: false,
  idle_timeout_secs: null,
  idle_remaining_secs: null,
  last_note: null,
  log_file_path: "C:\\logs\\llama-server.log",
  safety_warnings: [],
};

const SAMPLE_SAFETY: SystemSafetySnapshot = {
  platform_name: "windows",
  platform_supported: true,
  supports_tray: true,
  active_power_plan: { id: "381b", name: "Balanced" },
  available_power_plans: [{ id: "381b", name: "Balanced" }],
  high_performance_plan_id: "8c5e",
  switch_power_plan: true,
  switch_power_plan_on_battery: false,
  process_priority: "above_normal",
  dry_run: true,
  journal_path: "C:\\Users\\test\\restore.json",
  pending_journal_entries: [],
  journal_error: null,
  last_applied: null,
  last_recovery: null,
  recovery_dismissed: true,
  runtime_warnings: [],
  dry_run_log: [],
};

function createMockWebTransport(): WebPanelTransport {
  return {
    getSession: vi.fn().mockResolvedValue({
      mode: "web",
      csrf_token: "csrf-token-123",
      app_info: {
        name: "SpeedIA",
        version: "0.2.0",
        platform: "windows",
        platform_supported: true,
      },
      active_profile_id: "p_fast",
    } satisfies WebSessionResponse),
    getStatus: vi.fn().mockResolvedValue({
      status: { state: "running", pid: 4321, endpoint: "http://127.0.0.1:8080" },
      endpoint: "http://127.0.0.1:8080",
      pid: 4321,
      active_model_name: "Demo 3B",
      active_model_id: "m_0123456789abcdef01234567",
      active_profile_id: "p_0123456789abcdef01234567",
      restart_attempts: 0,
      max_restart_attempts: 2,
      auto_restart_enabled: false,
      idle_timeout_secs: null,
      idle_remaining_secs: null,
      last_note: null,
      last_note_code: null,
      safety_warnings: [],
      metrics_enabled: true,
      tuner_running: false,
    }),
    getTelemetry: vi.fn().mockResolvedValue({
      sampling_active: true,
      panel_visible: false,
      engine_active: true,
      web_clients: 1,
      sample_count: 1,
      history: [SAMPLE_TELEMETRY],
      latest: SAMPLE_TELEMETRY,
    }),
    getModels: vi.fn().mockResolvedValue({
      models: [
        {
          id: "m_0123456789abcdef01234567",
          name: "Demo 3B",
          total_size_bytes: 2 * 1024 ** 3,
          architecture: "llama",
          quantization_label: "Q4_K_M",
          parameter_label: "3B",
          architecture_kind: { kind: "dense" },
          max_context_tokens: 8192,
          fit_max_context_tokens: 8192,
          multipart: { status: "single_file" },
          fit_status: "fits",
          fits: true,
          performance: {
            source: "measured",
            tg_tokens_per_sec: 20.4,
            pp_tokens_per_sec: 126.5,
            goal: "fast",
          },
        },
      ],
      scanned_at_unix_ms: 1000,
    }),
    getProfiles: vi.fn().mockResolvedValue({
      active_profile_id: "p_0123456789abcdef01234567",
      profiles: [
        {
          id: "p_0123456789abcdef01234567",
          name: "Fast",
          goal: "fast",
          builtin: true,
          description: null,
          bench_tg_tps: 20.4,
          bench_pp_tps: 126.5,
          is_estimated: false,
          speed_source: "measured" as const,
          ctx_size: 4096,
          threads: 6,
          gpu_layers: 0,
          cache_type_k: null,
        },
      ],
    }),
    getLogs: vi.fn().mockResolvedValue({
      lines: [
        {
          seq: 1,
          timestamp_unix_ms: 1000,
          stream: "system",
          line: "Server ready on http://127.0.0.1:8080",
        },
      ],
      next_seq: 2,
    }),
    startEngine: vi.fn().mockResolvedValue({
      status: { state: "running", pid: 4321, endpoint: "http://127.0.0.1:8080" },
      endpoint: "http://127.0.0.1:8080",
      pid: 4321,
      active_model_name: "Demo 3B",
      active_model_id: "m_0123456789abcdef01234567",
      active_profile_id: "p_0123456789abcdef01234567",
      restart_attempts: 0,
      max_restart_attempts: 2,
      auto_restart_enabled: false,
      idle_timeout_secs: null,
      idle_remaining_secs: null,
      last_note: null,
      last_note_code: null,
      safety_warnings: [],
      metrics_enabled: true,
      tuner_running: false,
    }),
    stopEngine: vi.fn().mockResolvedValue({
      status: { state: "stopped" },
      endpoint: null,
      pid: null,
      active_model_name: null,
      active_model_id: null,
      active_profile_id: "p_0123456789abcdef01234567",
      restart_attempts: 0,
      max_restart_attempts: 2,
      auto_restart_enabled: false,
      idle_timeout_secs: null,
      idle_remaining_secs: null,
      last_note: null,
      last_note_code: null,
      safety_warnings: [],
      metrics_enabled: false,
      tuner_running: false,
    }),
    subscribeEvents: vi.fn().mockReturnValue(() => {}),
  };
}

describe("Automated Accessibility (axe-core), WCAG AA Contrast, Reduced Motion & Stage 7 Components", () => {
  it("CSS palette meets WCAG AA contrast (>= 4.5:1 for text) and supports prefers-reduced-motion & focus-visible", () => {
    const css = appCssRaw;
    expect(css).toContain("@media (prefers-reduced-motion: reduce)");
    expect(css).toContain(":focus-visible");
    expect(css).toContain(".skip-link:focus");

    const getBlockVars = (blockRegex: RegExp, label: string) => {
      const blockMatch = css.match(blockRegex);
      expect(blockMatch, `CSS block missing for ${label}`).not.toBeNull();
      const block = blockMatch![1];
      const getVar = (name: string): string => {
        const match = block.match(new RegExp(`--${name}:\\s*(#[0-9a-fA-F]{6})`));
        expect(match, `CSS variable --${name} missing in ${label}`).not.toBeNull();
        return match![1];
      };
      return {
        surface: getVar("color-surface"),
        elevated: getVar("color-surface-elevated"),
        subtle: getVar("color-surface-subtle"),
        text: getVar("color-text"),
        secondary: getVar("color-text-secondary"),
        accent: getVar("color-accent"),
        accentContrast: getVar("color-accent-contrast"),
        ok: getVar("color-comfortable-text"),
        okBg: getVar("color-comfortable-bg"),
        warn: getVar("color-tight-text"),
        warnBg: getVar("color-tight-bg"),
        err: getVar("color-no-fit-text"),
        errBg: getVar("color-no-fit-bg"),
        borderStrong: getVar("color-border-strong"),
      };
    };

    for (const [label, regex] of [
      ["light", /:root\s*\{([^}]*)\}/],
      ["dark", /:root\[data-theme="dark"\]\s*\{([^}]*)\}/],
    ] as const) {
      const v = getBlockVars(regex, label);
      for (const containerBg of [v.surface, v.elevated, v.subtle]) {
        expect(contrastRatio(v.text, containerBg), `${label} text`).toBeGreaterThanOrEqual(4.5);
        expect(contrastRatio(v.secondary, containerBg), `${label} secondary`).toBeGreaterThanOrEqual(4.5);
        expect(contrastRatio(v.accent, containerBg), `${label} accent`).toBeGreaterThanOrEqual(4.5);
        expect(contrastRatio(v.borderStrong, containerBg), `${label} borderStrong`).toBeGreaterThanOrEqual(3.0);
      }
      expect(contrastRatio(v.accentContrast, v.accent), `${label} accentContrast`).toBeGreaterThanOrEqual(4.5);
      expect(contrastRatio(v.ok, v.okBg), `${label} ok badge`).toBeGreaterThanOrEqual(4.5);
      expect(contrastRatio(v.warn, v.warnBg), `${label} warn badge`).toBeGreaterThanOrEqual(4.5);
      expect(contrastRatio(v.err, v.errBg), `${label} err badge`).toBeGreaterThanOrEqual(4.5);
    }
  });

  it("SimpleModePanel (with embedded ModelExplorer, planner warnings/alternatives, and Chat UI link) passes axe-core", async () => {
    await i18n.changeLanguage("es");
    const { container } = render(
      <I18nextProvider i18n={i18n}>
        <main>
          <h1>SpeedIA</h1>
          <SimpleModePanel
            modelPath="C:\\models\\large.gguf"
            onModelPathChange={vi.fn()}
            onBrowseModel={vi.fn().mockResolvedValue(undefined)}
            onAnalyzeModel={vi.fn().mockResolvedValue(undefined)}
            plannerLoading={false}
            plannerError={null}
            plannerResult={SAMPLE_PLANNER_RESULT}
            selectedEngine={{
              id: "managed:1",
              label: "llama.cpp b13091",
              source: "managed_download",
              binary_path: "C:\\engines\\llama-server.exe",
              tag: "b13091",
              backend: "vulkan",
              accepted: true,
            }}
            onAcceptEngine={vi.fn().mockResolvedValue(undefined)}
            onBrowseEngineBinary={vi.fn().mockResolvedValue(undefined)}
            onCheckReleases={vi.fn().mockResolvedValue(null)}
            onDownloadRelease={vi.fn().mockResolvedValue(null)}
            profilesResponse={SAMPLE_PROFILES}
            activeProfileId="builtin:fast"
            onSelectProfile={vi.fn().mockResolvedValue(undefined)}
            preview={{
              args: ["llama-server.exe", "-m", "large.gguf"],
              command_line: "llama-server.exe -m large.gguf",
              omitted_flags: [],
            }}
            snapshot={SAMPLE_ENGINE_SNAPSHOT}
            logs={[]}
            onClearLogs={vi.fn().mockResolvedValue(undefined)}
            onLaunch={vi.fn().mockResolvedValue(undefined)}
            onStop={vi.fn().mockResolvedValue(undefined)}
            onRestart={vi.fn().mockResolvedValue(undefined)}
            busyAction={false}
            errorMsg={null}
            onSwitchToAdvanced={vi.fn()}
            tunerSnapshot={null}
            onStartOptimize={vi.fn().mockResolvedValue(undefined)}
            onCancelOptimize={vi.fn().mockResolvedValue(undefined)}
            onDiscardCheckpoint={vi.fn().mockResolvedValue(undefined)}
            onClearBenchCache={vi.fn().mockResolvedValue(undefined)}
            modelExplorer={{
              scanResult: SAMPLE_SCAN,
              scanning: false,
              errorMsg: null,
              onAddFolder: vi.fn().mockResolvedValue(undefined),
              onRemoveFolder: vi.fn().mockResolvedValue(undefined),
              onRescan: vi.fn().mockResolvedValue(undefined),
              onSelectModel: vi.fn(),
              onOptimizeModel: vi.fn().mockResolvedValue(undefined),
              onLaunchModel: vi.fn().mockResolvedValue(undefined),
            }}
          />
        </main>
      </I18nextProvider>,
    );

    expect(screen.getByText(/Alternativas sugeridas/i)).toBeInTheDocument();
    expect(screen.getByText(/Usar una cuantización Q3_K_M/i)).toBeInTheDocument();
    const chatLink = screen.getByRole("link", {
      name: /Abrir interfaz de chat/i,
    });
    expect(chatLink).toHaveAttribute("href", "http://127.0.0.1:8080");
    expect(chatLink).toHaveAttribute("rel", "noopener noreferrer");

    await expectNoAxeViolations(container);
  });

  it("AdvancedParamsPanel (with parameter tooltips), TelemetryPanel (with chart text summary), EnginePanel, ModelExplorerPanel, TunerPanel, and SystemSafetyPanel pass axe-core", async () => {
    await i18n.changeLanguage("en");
    const { container } = render(
      <I18nextProvider i18n={i18n}>
        <main>
          <h1>SpeedIA</h1>
          <ModelExplorerPanel
            scanResult={SAMPLE_SCAN}
            scanning={false}
            errorMsg={null}
            selectedModelPath="C:\\models\\demo.gguf"
            busyAction={false}
            tunerRunning={false}
            onAddFolder={vi.fn().mockResolvedValue(undefined)}
            onRemoveFolder={vi.fn().mockResolvedValue(undefined)}
            onRescan={vi.fn().mockResolvedValue(undefined)}
            onSelectModel={vi.fn()}
            onOptimizeModel={vi.fn().mockResolvedValue(undefined)}
            onLaunchModel={vi.fn().mockResolvedValue(undefined)}
          />
          <TelemetryPanel
            visible={true}
            onToggleVisible={vi.fn()}
            engineActive={true}
            snapshot={{
              sampling_active: true,
              panel_visible: true,
              engine_active: true,
              sample_count: 1,
              history: [SAMPLE_TELEMETRY],
              latest: SAMPLE_TELEMETRY,
            }}
            samples={[SAMPLE_TELEMETRY]}
          />
          <TunerPanel
            compact={false}
            modelPath="C:\\models\\demo.gguf"
            hasAcceptedEngine={true}
            goal="fast"
            snapshot={null}
            onStartOptimize={vi.fn().mockResolvedValue(undefined)}
            onCancelOptimize={vi.fn().mockResolvedValue(undefined)}
            onDiscardCheckpoint={vi.fn().mockResolvedValue(undefined)}
            onClearCache={vi.fn().mockResolvedValue(undefined)}
            onSelectProfile={vi.fn().mockResolvedValue(undefined)}
          />
          <AdvancedParamsPanel
            lang="en"
            catalog={SAMPLE_CATALOG}
            profilesResponse={SAMPLE_PROFILES}
            activeProfileId="builtin:fast"
            draftConfig={SAMPLE_CONFIG}
            supportedFlags={null}
            preview={null}
            snapshot={null}
            busyAction={false}
            hasAcceptedEngine={true}
            modelPath="C:\\models\\demo.gguf"
            onDraftChange={vi.fn()}
            onSelectProfile={vi.fn().mockResolvedValue(undefined)}
            onResetToProfile={vi.fn()}
            onSaveCustomProfile={vi.fn().mockResolvedValue(undefined)}
            onDeleteCustomProfile={vi.fn().mockResolvedValue(undefined)}
            onExportProfile={vi.fn().mockResolvedValue(undefined)}
            onImportProfile={vi.fn().mockResolvedValue(undefined)}
            onLaunch={vi.fn().mockResolvedValue(undefined)}
            onStop={vi.fn().mockResolvedValue(undefined)}
            onRestart={vi.fn().mockResolvedValue(undefined)}
          />
          <EnginePanel
            engines={[]}
            selectedEngine={null}
            customPathInput=""
            onSelectEngine={vi.fn().mockResolvedValue(undefined)}
            onClearCustomPath={vi.fn().mockResolvedValue(undefined)}
            onBrowseBinary={vi.fn().mockResolvedValue(undefined)}
            onAcceptEngine={vi.fn().mockResolvedValue(undefined)}
            probe={null}
            probing={false}
            onProbe={vi.fn().mockResolvedValue(undefined)}
            onCheckReleases={vi.fn().mockResolvedValue(null)}
            onDownloadRelease={vi.fn().mockResolvedValue(null)}
            idleMinutes="0"
            onIdleMinutesChange={vi.fn()}
            autoRestart={false}
            onAutoRestartChange={vi.fn()}
            maxRestarts="2"
            onMaxRestartsChange={vi.fn()}
            snapshot={SAMPLE_ENGINE_SNAPSHOT}
            logs={[]}
            logFilePath="C:\\logs\\llama-server.log"
            onRefreshLogs={vi.fn().mockResolvedValue(undefined)}
            onClearLogs={vi.fn().mockResolvedValue(undefined)}
            errorMsg={null}
          />
          <SystemSafetyPanel
            safety={SAMPLE_SAFETY}
            engineActive={false}
            onSafetyChange={vi.fn()}
            onRefresh={vi.fn().mockResolvedValue(undefined)}
            onUpdateSettings={vi.fn().mockResolvedValue(SAMPLE_SAFETY)}
            onClearDryRunLog={vi.fn().mockResolvedValue(SAMPLE_SAFETY)}
          />
        </main>
      </I18nextProvider>,
    );

    // Every parameter renders a tooltip trigger and popover text.
    expect(
      screen.getByRole("button", { name: /Parameter info for CPU Threads/i }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: /Parameter info for Memory Lock/i }),
    ).toBeInTheDocument();

    // Telemetry SVG chart exposes an accessible textual summary via aria-describedby.
    const chart = screen.getByRole("img", {
      name: /Live telemetry history chart/i,
    });
    expect(chart).toHaveAttribute("aria-describedby", "telemetry-chart-summary");
    expect(
      container.querySelector("#telemetry-chart-summary"),
    ).toHaveTextContent(/42\.5%/);

    await expectNoAxeViolations(container);
  });

  it("FirstRunWizard navigates 3 steps, supports Escape skip, and passes axe-core", async () => {
    await i18n.changeLanguage("es");
    const onSkip = vi.fn().mockResolvedValue(undefined);
    const onComplete = vi.fn().mockResolvedValue(undefined);
    const onAddModelFolder = vi.fn().mockResolvedValue(undefined);

    const { container } = render(
      <I18nextProvider i18n={i18n}>
        <FirstRunWizard
          open={true}
          hardware={SAMPLE_HW}
          hardwareLoading={false}
          onRefreshHardware={vi.fn().mockResolvedValue(undefined)}
          selectedEngine={null}
          onCheckReleases={vi.fn().mockResolvedValue(null)}
          onDownloadRelease={vi.fn().mockResolvedValue(null)}
          onAcceptEngine={vi.fn().mockResolvedValue(undefined)}
          onBrowseEngineBinary={vi.fn().mockResolvedValue(undefined)}
          modelScan={SAMPLE_SCAN}
          modelsScanning={false}
          onAddModelFolder={onAddModelFolder}
          onComplete={onComplete}
          onSkip={onSkip}
        />
      </I18nextProvider>,
    );

    expect(screen.getByRole("dialog")).toHaveAttribute("aria-modal", "true");
    expect(screen.getByText(/AMD Ryzen 5 7530U/)).toBeInTheDocument();
    await expectNoAxeViolations(container);

    // Step 1 -> Step 2 -> Step 3 -> Finish
    fireEvent.click(screen.getByRole("button", { name: /Siguiente/i }));
    expect(screen.getByText(/Elegir y configurar el motor/i)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /Siguiente/i }));
    expect(screen.getByText(/Añadir carpeta de modelos/i)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /Empezar a usar SpeedIA/i }));
    expect(onComplete).toHaveBeenCalledTimes(1);

    // Escape closes/skips the dialog.
    fireEvent.keyDown(window, { key: "Escape" });
    expect(onSkip).toHaveBeenCalledTimes(1);
  });

  it("UX-03: FirstRunWizard supports llama.cpp (explicit acceptance) and Ollama (installed, missing with copyable text, empty models) with axe-core", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });

    await i18n.changeLanguage("es");
    const onEngineKindChange = vi.fn().mockResolvedValue(undefined);
    const onAcceptEngine = vi.fn().mockResolvedValue(undefined);
    const onRefreshOllama = vi.fn().mockResolvedValue(undefined);
    const onBrowseOllamaBinary = vi.fn().mockResolvedValue(undefined);

    const unacceptedLlama = {
      id: "managed:b13091",
      source: "managed_download" as const,
      label: "llama.cpp b13091",
      backend: "vulkan",
      binary_path: "C:\\engines\\llama-server.exe",
      accepted: false,
      selected: true,
      tag: "b13091",
      asset_name: "llama-b13091-bin-win-vulkan-x64.zip",
      sha256: "a".repeat(64),
      sha256_verified: true,
      companion_asset_name: null,
      companion_sha256: null,
    };

    // 1. llama.cpp unaccepted -> requires checkbox before Accept button enables
    const view1 = render(
      <I18nextProvider i18n={i18n}>
        <FirstRunWizard
          open={true}
          hardware={SAMPLE_HW}
          hardwareLoading={false}
          onRefreshHardware={vi.fn().mockResolvedValue(undefined)}
          selectedEngine={unacceptedLlama}
          onCheckReleases={vi.fn().mockResolvedValue(null)}
          onDownloadRelease={vi.fn().mockResolvedValue(null)}
          onAcceptEngine={onAcceptEngine}
          onBrowseEngineBinary={vi.fn().mockResolvedValue(undefined)}
          modelScan={SAMPLE_SCAN}
          modelsScanning={false}
          onAddModelFolder={vi.fn().mockResolvedValue(undefined)}
          onComplete={vi.fn().mockResolvedValue(undefined)}
          onSkip={vi.fn().mockResolvedValue(undefined)}
          engineKind="llama_cpp"
          onEngineKindChange={onEngineKindChange}
        />
      </I18nextProvider>,
    );
    fireEvent.click(screen.getByRole("button", { name: /Siguiente/i }));
    const llamaRadio = screen.getByRole("radio", { name: /llama\.cpp/i });
    const ollamaRadio = screen.getByRole("radio", { name: /Ollama/i });
    expect(llamaRadio).toHaveAttribute("aria-checked", "true");
    expect(ollamaRadio).toHaveAttribute("aria-checked", "false");
    const acceptBtn = screen.getByRole("button", {
      name: /Aceptar binario descargado/i,
    });
    expect(acceptBtn).toBeDisabled();
    fireEvent.click(screen.getByRole("checkbox"));
    expect(acceptBtn).toBeEnabled();
    fireEvent.click(acceptBtn);
    expect(onAcceptEngine).toHaveBeenCalledWith("managed:b13091");
    await expectNoAxeViolations(view1.container);
    fireEvent.click(ollamaRadio);
    expect(onEngineKindChange).toHaveBeenCalledWith("ollama");
    view1.unmount();

    // 2. Ollama not installed -> plain text URL with Copy button (no clickable external link), browse & refresh
    const missingOllama = {
      installed: false,
      binary_path: null,
      version: null,
      port: 11434,
      selected_model: null,
      server_running: false,
      models: [],
    };
    const view2 = render(
      <I18nextProvider i18n={i18n}>
        <FirstRunWizard
          open={true}
          hardware={SAMPLE_HW}
          hardwareLoading={false}
          onRefreshHardware={vi.fn().mockResolvedValue(undefined)}
          selectedEngine={null}
          onCheckReleases={vi.fn().mockResolvedValue(null)}
          onDownloadRelease={vi.fn().mockResolvedValue(null)}
          onAcceptEngine={vi.fn().mockResolvedValue(undefined)}
          onBrowseEngineBinary={vi.fn().mockResolvedValue(undefined)}
          modelScan={null}
          modelsScanning={false}
          onAddModelFolder={vi.fn().mockResolvedValue(undefined)}
          onComplete={vi.fn().mockResolvedValue(undefined)}
          onSkip={vi.fn().mockResolvedValue(undefined)}
          engineKind="ollama"
          onEngineKindChange={onEngineKindChange}
          ollamaInfo={missingOllama}
          onRefreshOllama={onRefreshOllama}
          onBrowseOllamaBinary={onBrowseOllamaBinary}
          sizeRecommendation={{
            status: "unknown",
            reason: "memory_unknown",
            recommended_min_bytes: null,
            recommended_max_bytes: null,
            tight_max_bytes: null,
            max_with_ram_offload_bytes: null,
            ram_budget_bytes: null,
            vram_budget_bytes: null,
            reference_kv_bytes: 536_870_912,
            reference_context_tokens: 4096,
            has_dedicated_gpu: false,
            integrated_gpu_shared_memory: true,
          }}
        />
      </I18nextProvider>,
    );
    fireEvent.click(screen.getByRole("button", { name: /Siguiente/i }));
    expect(screen.queryByRole("link")).not.toBeInTheDocument();
    expect(screen.getByText("https://ollama.com/download")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /Copiar enlace/i }));
    expect(writeText).toHaveBeenCalledWith("https://ollama.com/download");
    fireEvent.click(
      screen.getByRole("button", { name: /Seleccionar ejecutable ollama/i }),
    );
    expect(onBrowseOllamaBinary).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByRole("button", { name: /Actualizar Ollama/i }));
    expect(onRefreshOllama).toHaveBeenCalledTimes(1);
    await expectNoAxeViolations(view2.container);
    // Step 3 with Ollama & 0 models shows Ollama empty-model hint + unknown-memory guidance (not GGUF folder button)
    fireEvent.click(screen.getByRole("button", { name: /Siguiente/i }));
    expect(
      screen.queryByRole("button", { name: /Añadir carpeta/i }),
    ).not.toBeInTheDocument();
    expect(screen.getByText(/ollama pull/i)).toBeInTheDocument();
    expect(screen.getByText(/no inventará un rango/i)).toBeInTheDocument();
    await expectNoAxeViolations(view2.container);
    view2.unmount();

    // 3. Ollama installed with local models (English parity check)
    await i18n.changeLanguage("en");
    const installedOllama = {
      installed: true,
      binary_path: "C:\\Ollama\\ollama.exe",
      version: "0.33.2",
      port: 11434,
      selected_model: null,
      server_running: false,
      models: [
        {
          name: "sample:tag",
          size_bytes: 2_000_000_000,
          family: null,
          parameter_size: null,
          quantization_level: null,
          source: "local_manifest" as const,
        },
      ],
    };
    const view3 = render(
      <I18nextProvider i18n={i18n}>
        <FirstRunWizard
          open={true}
          hardware={SAMPLE_HW}
          hardwareLoading={false}
          onRefreshHardware={vi.fn().mockResolvedValue(undefined)}
          selectedEngine={null}
          onCheckReleases={vi.fn().mockResolvedValue(null)}
          onDownloadRelease={vi.fn().mockResolvedValue(null)}
          onAcceptEngine={vi.fn().mockResolvedValue(undefined)}
          onBrowseEngineBinary={vi.fn().mockResolvedValue(undefined)}
          modelScan={null}
          modelsScanning={false}
          onAddModelFolder={vi.fn().mockResolvedValue(undefined)}
          onComplete={vi.fn().mockResolvedValue(undefined)}
          onSkip={vi.fn().mockResolvedValue(undefined)}
          engineKind="ollama"
          onEngineKindChange={onEngineKindChange}
          ollamaInfo={installedOllama}
          onRefreshOllama={onRefreshOllama}
          onBrowseOllamaBinary={onBrowseOllamaBinary}
        />
      </I18nextProvider>,
    );
    fireEvent.click(screen.getByRole("button", { name: /Next/i }));
    expect(screen.getByText(/Ollama v0\.33\.2/i)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /Next/i }));
    expect(screen.getByText(/sample:tag/)).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: /Add Folder/i }),
    ).not.toBeInTheDocument();
    await expectNoAxeViolations(view3.container);
    view3.unmount();
  });

  it("WebPanelSettingsPanel validates ports, displays token URL/rotate controls, and passes axe-core", async () => {
    await i18n.changeLanguage("en");
    const onConfigure = vi.fn().mockResolvedValue(null);
    const onGenerateLink = vi.fn().mockResolvedValue(null);
    const onRotateToken = vi.fn().mockResolvedValue(null);
    const activeStatus: WebPanelStatusSnapshot = {
      enabled: true,
      running: true,
      bind_host: "127.0.0.1",
      configured_port: 49152,
      active_port: 49152,
      url_with_token: "http://127.0.0.1:49152/?t=abcdef0123456789",
      active_sessions: 1,
      sse_clients: 1,
      last_error: null,
    };

    const { container, rerender } = render(
      <I18nextProvider i18n={i18n}>
        <main>
          <h1>SpeedIA</h1>
          <WebPanelSettingsPanel
            status={activeStatus}
            onConfigure={onConfigure}
            onGenerateLink={onGenerateLink}
            onRotateToken={onRotateToken}
            onRefresh={vi.fn().mockResolvedValue(undefined)}
          />
        </main>
      </I18nextProvider>,
    );

    const portInput = screen.getByLabelText(/Fixed port/i);
    fireEvent.change(portInput, { target: { value: "99999" } });
    fireEvent.click(screen.getByRole("button", { name: /Apply Port/i }));
    expect(screen.getByRole("alert")).toHaveTextContent(/1 and 65535/i);
    expect(onConfigure).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: /Generate New Link/i }));
    await waitFor(() => {
      expect(onGenerateLink).toHaveBeenCalledTimes(1);
    });
    await waitFor(() => {
      expect(
        screen.getByRole("button", { name: /Rotate Token/i }),
      ).toBeEnabled();
    });

    fireEvent.click(screen.getByRole("button", { name: /Rotate Token/i }));
    await waitFor(() => {
      expect(onRotateToken).toHaveBeenCalledTimes(1);
    });

    await expectNoAxeViolations(container);

    rerender(
      <I18nextProvider i18n={i18n}>
        <main>
          <h1>SpeedIA</h1>
          <WebPanelSettingsPanel
            status={{ ...activeStatus, url_with_token: null }}
            onConfigure={onConfigure}
            onGenerateLink={onGenerateLink}
            onRotateToken={onRotateToken}
            onRefresh={vi.fn().mockResolvedValue(undefined)}
          />
        </main>
      </I18nextProvider>,
    );
    expect(
      screen.getByText(/already been used/i),
    ).toBeInTheDocument();
    await expectNoAxeViolations(container);
  });

  it("WebPanelView exposes only D21 controls (hiding D22 admin flows), handles session expiry, and passes axe-core", async () => {
    await i18n.changeLanguage("en");
    const transport = createMockWebTransport();
    const session: WebSessionResponse = {
      mode: "web",
      csrf_token: "csrf-token-123",
      app_info: {
        name: "SpeedIA",
        version: "0.2.0",
        platform: "windows",
        platform_supported: true,
      },
      active_profile_id: "p_0123456789abcdef01234567",
    };

    const { container } = render(
      <I18nextProvider i18n={i18n}>
        <WebPanelView transport={transport} session={session} />
      </I18nextProvider>,
    );

    await waitFor(() => {
      expect(screen.getAllByText(/Demo 3B/).length).toBeGreaterThanOrEqual(1);
    });

    // D22: Desktop-only admin actions must not exist in WebPanelView.
    expect(screen.queryByText(/Check Releases/i)).not.toBeInTheDocument();
    expect(screen.queryByText(/Add Folder/i)).not.toBeInTheDocument();
    expect(screen.queryByText(/Import JSON/i)).not.toBeInTheDocument();
    expect(screen.queryByText(/Optimize \(/i)).not.toBeInTheDocument();

    // Stop invokes transport.stopEngine().
    fireEvent.click(screen.getByRole("button", { name: /Stop Server/i }));
    await waitFor(() => {
      expect(transport.stopEngine).toHaveBeenCalledTimes(1);
    });

    await expectNoAxeViolations(container);

    // Expired session renders clear alert banner.
    (transport.stopEngine as ReturnType<typeof vi.fn>).mockRejectedValueOnce(
      new WebSessionExpiredError(401),
    );
    (transport.getStatus as ReturnType<typeof vi.fn>).mockRejectedValueOnce(
      new WebSessionExpiredError(401),
    );
    fireEvent.click(screen.getByRole("button", { name: /Refresh/i }));
    await waitFor(() => {
      expect(
        screen.getByText(/Web panel session expired/i),
      ).toBeInTheDocument();
    });
  });

  it("SimpleModePanel and EnginePanel in Ollama mode pass axe-core with zero violations", async () => {
    await i18n.changeLanguage("es");
    const ollamaInfo = {
      installed: true,
      binary_path: "/usr/local/bin/ollama",
      version: "0.33.2",
      port: 11434,
      selected_model: "qwen2.5:3b",
      server_running: true,
      models: [
        {
          name: "qwen2.5:3b",
          size_bytes: 1_900_000_000,
          family: "qwen2",
          parameter_size: "3B",
          quantization_level: "Q4_K_M",
          source: "live_api" as const,
        },
      ],
    };

    const { container } = render(
      <I18nextProvider i18n={i18n}>
        <main>
          <h1>SpeedIA</h1>
          <SimpleModePanel
            modelPath=""
            onModelPathChange={vi.fn()}
            onBrowseModel={vi.fn().mockResolvedValue(undefined)}
            onAnalyzeModel={vi.fn().mockResolvedValue(undefined)}
            plannerLoading={false}
            plannerError={null}
            plannerResult={null}
            selectedEngine={null}
            onAcceptEngine={vi.fn().mockResolvedValue(undefined)}
            onBrowseEngineBinary={vi.fn().mockResolvedValue(undefined)}
            onCheckReleases={vi.fn().mockResolvedValue(null)}
            onDownloadRelease={vi.fn().mockResolvedValue(null)}
            profilesResponse={SAMPLE_PROFILES}
            activeProfileId="builtin:fast"
            onSelectProfile={vi.fn().mockResolvedValue(undefined)}
            preview={{
              args: ["ollama", "serve"],
              command_line: "OLLAMA_HOST=127.0.0.1:11434 ollama serve",
              env_vars: [["OLLAMA_HOST", "127.0.0.1:11434"]],
              omitted_flags: [],
            }}
            snapshot={null}
            logs={[]}
            busyAction={false}
            errorMsg={null}
            onLaunch={vi.fn().mockResolvedValue(undefined)}
            onStop={vi.fn().mockResolvedValue(undefined)}
            onRestart={vi.fn().mockResolvedValue(undefined)}
            onClearLogs={vi.fn().mockResolvedValue(undefined)}
            onSwitchToAdvanced={vi.fn()}
            tunerSnapshot={null}
            onStartOptimize={vi.fn().mockResolvedValue(undefined)}
            onCancelOptimize={vi.fn().mockResolvedValue(undefined)}
            onDiscardCheckpoint={vi.fn().mockResolvedValue(undefined)}
            onClearBenchCache={vi.fn().mockResolvedValue(undefined)}
            engineKind="ollama"
            onEngineKindChange={vi.fn().mockResolvedValue(undefined)}
            ollamaInfo={ollamaInfo}
            ollamaPort="11434"
            onOllamaPortChange={vi.fn()}
            ollamaModel="qwen2.5:3b"
            onOllamaModelChange={vi.fn()}
            onRefreshOllama={vi.fn().mockResolvedValue(undefined)}
            onBrowseOllamaBinary={vi.fn().mockResolvedValue(undefined)}
          />
          <EnginePanel
            engines={[]}
            selectedEngine={null}
            customPathInput=""
            onSelectEngine={vi.fn().mockResolvedValue(undefined)}
            onClearCustomPath={vi.fn().mockResolvedValue(undefined)}
            onBrowseBinary={vi.fn().mockResolvedValue(undefined)}
            onAcceptEngine={vi.fn().mockResolvedValue(undefined)}
            probe={null}
            probing={false}
            onProbe={vi.fn().mockResolvedValue(undefined)}
            onCheckReleases={vi.fn().mockResolvedValue(null)}
            onDownloadRelease={vi.fn().mockResolvedValue(null)}
            idleMinutes="5"
            onIdleMinutesChange={vi.fn()}
            autoRestart={false}
            onAutoRestartChange={vi.fn()}
            maxRestarts="2"
            onMaxRestartsChange={vi.fn()}
            snapshot={null}
            logs={[]}
            logFilePath=""
            onRefreshLogs={vi.fn().mockResolvedValue(undefined)}
            onClearLogs={vi.fn().mockResolvedValue(undefined)}
            errorMsg={null}
            engineKind="ollama"
            onEngineKindChange={vi.fn().mockResolvedValue(undefined)}
            ollamaInfo={ollamaInfo}
            ollamaPort="11434"
            onOllamaPortChange={vi.fn()}
            ollamaModel="qwen2.5:3b"
            onOllamaModelChange={vi.fn()}
            onRefreshOllama={vi.fn().mockResolvedValue(undefined)}
            onBrowseOllamaBinary={vi.fn().mockResolvedValue(undefined)}
            onClearOllamaBinary={vi.fn().mockResolvedValue(undefined)}
          />
        </main>
      </I18nextProvider>,
    );

    await expectNoAxeViolations(container);
  });

  it("H6-04: FirstRunWizard traps Shift+Tab/Tab, moves focus on step change, and marks aria-current=step", async () => {
    await i18n.changeLanguage("en");
    const onSkip = vi.fn().mockResolvedValue(undefined);
    const onComplete = vi.fn().mockResolvedValue(undefined);

    render(
      <I18nextProvider i18n={i18n}>
        <div>
          <button type="button">Outside Control</button>
          <FirstRunWizard
            open={true}
            hardware={SAMPLE_HW}
            hardwareLoading={false}
            onRefreshHardware={vi.fn().mockResolvedValue(undefined)}
            selectedEngine={null}
            onCheckReleases={vi.fn().mockResolvedValue(null)}
            onDownloadRelease={vi.fn().mockResolvedValue(null)}
            onAcceptEngine={vi.fn().mockResolvedValue(undefined)}
            onBrowseEngineBinary={vi.fn().mockResolvedValue(undefined)}
            modelScan={SAMPLE_SCAN}
            modelsScanning={false}
            onAddModelFolder={vi.fn().mockResolvedValue(undefined)}
            onComplete={onComplete}
            onSkip={onSkip}
          />
        </div>
      </I18nextProvider>,
    );

    const dialog = screen.getByRole("dialog");
    expect(document.activeElement).toBe(dialog);

    // Shift+Tab immediately on dialog open must wrap to the last focusable button inside the dialog.
    fireEvent.keyDown(window, { key: "Tab", shiftKey: true });
    expect(dialog.contains(document.activeElement)).toBe(true);
    expect(document.activeElement).toHaveTextContent(/Next/i);

    // Tab from the last button must wrap back to the first focusable button inside the dialog.
    fireEvent.keyDown(window, { key: "Tab", shiftKey: false });
    expect(dialog.contains(document.activeElement)).toBe(true);
    expect(document.activeElement).toHaveTextContent(/Skip for now/i);

    // Active step pill exposes aria-current="step".
    const stepItems = screen.getAllByRole("listitem");
    expect(stepItems[0]).toHaveAttribute("aria-current", "step");
    expect(stepItems[1]).not.toHaveAttribute("aria-current");

    // Advancing to step 2 moves focus into the step 2 heading inside the dialog (not document.body).
    fireEvent.click(screen.getByRole("button", { name: /^Next$/i }));
    expect(dialog.contains(document.activeElement)).toBe(true);
    expect(document.activeElement).not.toBe(document.body);
    expect(stepItems[1]).toHaveAttribute("aria-current", "step");
  });

  it("H6-04: AdvancedParamsPanel tooltips remove duplicate title, wire aria-describedby to tooltip id, and dismiss on Escape", async () => {
    await i18n.changeLanguage("en");
    const { container } = render(
      <I18nextProvider i18n={i18n}>
        <main>
          <AdvancedParamsPanel
            lang="en"
            catalog={SAMPLE_CATALOG}
            profilesResponse={SAMPLE_PROFILES}
            activeProfileId="builtin:fast"
            draftConfig={SAMPLE_CONFIG}
            supportedFlags={{ flags: ["--threads", "--mlock"], flash_attn_style: "value_flag" }}
            preview={null}
            snapshot={null}
            busyAction={false}
            hasAcceptedEngine={true}
            modelPath="C:\\models\\demo.gguf"
            onDraftChange={vi.fn()}
            onSelectProfile={vi.fn().mockResolvedValue(undefined)}
            onResetToProfile={vi.fn()}
            onSaveCustomProfile={vi.fn().mockResolvedValue(undefined)}
            onDeleteCustomProfile={vi.fn().mockResolvedValue(undefined)}
            onExportProfile={vi.fn().mockResolvedValue(undefined)}
            onImportProfile={vi.fn().mockResolvedValue(undefined)}
            onLaunch={vi.fn().mockResolvedValue(undefined)}
            onStop={vi.fn().mockResolvedValue(undefined)}
            onRestart={vi.fn().mockResolvedValue(undefined)}
          />
        </main>
      </I18nextProvider>,
    );

    const tooltipBtn = screen.getByRole("button", {
      name: /Parameter info for CPU Threads/i,
    });
    expect(tooltipBtn).not.toHaveAttribute("title");

    const describedById = tooltipBtn.getAttribute("aria-describedby");
    expect(describedById).toBeTruthy();
    const tooltipEl = container.querySelector(`#${describedById}`);
    expect(tooltipEl).toHaveAttribute("role", "tooltip");

    // Focus opens tooltip; Escape dismisses it per WCAG 2.1 SC 1.4.13.
    fireEvent.focus(tooltipBtn);
    const wrap = tooltipBtn.closest(".param-tooltip-wrap");
    expect(wrap).not.toHaveClass("param-tooltip-dismissed");
    fireEvent.keyDown(window, { key: "Escape" });
    expect(wrap).toHaveClass("param-tooltip-dismissed");

    // Blur & refocus clears dismissal.
    fireEvent.blur(tooltipBtn);
    fireEvent.focus(tooltipBtn);
    expect(wrap).not.toHaveClass("param-tooltip-dismissed");
  });

  it("HeaderMenu (expanded) and AdvancedModeDialog pass axe-core", async () => {
    await i18n.changeLanguage("es");
    const { container: menuContainer } = render(
      <I18nextProvider i18n={i18n}>
        <main>
          <HeaderMenu
            currentLang="es"
            onLanguageChange={vi.fn()}
            mode="simple"
            onModeChange={vi.fn()}
          />
        </main>
      </I18nextProvider>,
    );
    fireEvent.click(
      screen.getByRole("button", { name: /Abrir menú de opciones/i }),
    );
    await expectNoAxeViolations(menuContainer);
    cleanup();

    const { container: dialogContainer } = render(
      <I18nextProvider i18n={i18n}>
        <main>
          <AdvancedModeDialog
            open={true}
            onCancel={vi.fn()}
            onConfirm={vi.fn()}
          />
        </main>
      </I18nextProvider>,
    );
    await expectNoAxeViolations(dialogContainer);
  });

  it("SimpleModePanel and EnginePanel with local Router bridge pass axe-core", async () => {
    await i18n.changeLanguage("es");
    const bridgeOn = {
      enabled: true,
      router_detected: true,
      session_file_active: true,
      desktop_portable: true,
    };
    const { container } = render(
      <I18nextProvider i18n={i18n}>
        <main>
          <h1>SpeedIA</h1>
          <SimpleModePanel
            modelPath=""
            onModelPathChange={vi.fn()}
            onBrowseModel={vi.fn().mockResolvedValue(undefined)}
            onAnalyzeModel={vi.fn().mockResolvedValue(undefined)}
            plannerLoading={false}
            plannerError={null}
            plannerResult={null}
            selectedEngine={null}
            onAcceptEngine={vi.fn().mockResolvedValue(undefined)}
            onBrowseEngineBinary={vi.fn().mockResolvedValue(undefined)}
            onCheckReleases={vi.fn().mockResolvedValue(null)}
            onDownloadRelease={vi.fn().mockResolvedValue(null)}
            profilesResponse={SAMPLE_PROFILES}
            activeProfileId="builtin:fast"
            onSelectProfile={vi.fn().mockResolvedValue(undefined)}
            preview={null}
            snapshot={null}
            logs={[]}
            busyAction={false}
            errorMsg={null}
            onLaunch={vi.fn().mockResolvedValue(undefined)}
            onStop={vi.fn().mockResolvedValue(undefined)}
            onRestart={vi.fn().mockResolvedValue(undefined)}
            onClearLogs={vi.fn().mockResolvedValue(undefined)}
            onSwitchToAdvanced={vi.fn()}
            tunerSnapshot={null}
            onStartOptimize={vi.fn().mockResolvedValue(undefined)}
            onCancelOptimize={vi.fn().mockResolvedValue(undefined)}
            onDiscardCheckpoint={vi.fn().mockResolvedValue(undefined)}
            onClearBenchCache={vi.fn().mockResolvedValue(undefined)}
            routerBridgeStatus={bridgeOn}
            onToggleRouterBridge={vi.fn().mockResolvedValue(undefined)}
          />
          <EnginePanel
            engines={[]}
            selectedEngine={null}
            customPathInput=""
            onSelectEngine={vi.fn().mockResolvedValue(undefined)}
            onClearCustomPath={vi.fn().mockResolvedValue(undefined)}
            onBrowseBinary={vi.fn().mockResolvedValue(undefined)}
            onAcceptEngine={vi.fn().mockResolvedValue(undefined)}
            probe={null}
            probing={false}
            onProbe={vi.fn().mockResolvedValue(undefined)}
            onCheckReleases={vi.fn().mockResolvedValue(null)}
            onDownloadRelease={vi.fn().mockResolvedValue(null)}
            idleMinutes="0"
            onIdleMinutesChange={vi.fn()}
            autoRestart={false}
            onAutoRestartChange={vi.fn()}
            maxRestarts="2"
            onMaxRestartsChange={vi.fn()}
            requireApiKey={true}
            onRequireApiKeyChange={vi.fn().mockResolvedValue(undefined)}
            routerBridgeStatus={{
              enabled: false,
              router_detected: true,
              session_file_active: false,
              desktop_portable: false,
            }}
            onToggleRouterBridge={vi.fn().mockResolvedValue(undefined)}
            snapshot={null}
            logs={[]}
            logFilePath=""
            onRefreshLogs={vi.fn().mockResolvedValue(undefined)}
            onClearLogs={vi.fn().mockResolvedValue(undefined)}
            errorMsg={null}
          />
        </main>
      </I18nextProvider>,
    );
    await expectNoAxeViolations(container);
  });

  it("ShareBenchReportDialog and TunerPanel seed card have zero WCAG 2.1 AA axe violations", async () => {
    await i18n.changeLanguage("es");
    const sampleReport = {
      schema: "speedia.bench_report.v1" as const,
      schemaVersion: 1 as const,
      speediaVersion: "0.2.2",
      createdAtUtc: "2027-01-02",
      hardware: {
        profile: {
          schema: "speedia-hw-profile" as const,
          schemaVersion: 1 as const,
          ramGb: 30,
          ramType: "ddr4" as const,
          gpuMemoryType: "uma" as const,
          cpuVendor: "amd" as const,
          cpuCores: 6,
          cpuModel: "AMD Ryzen 5 7530U",
        },
        osFamily: "windows",
        cpuArch: "x86_64",
        gpuName: "AMD Radeon Graphics",
        gpuBackend: "vulkan",
        powerState: "battery" as const,
        hardwareHash: "a".repeat(64),
      },
      model: {
        modelFastHash: "b".repeat(64),
        name: "Demo",
        architecture: "llama",
        quantization: "Q4_K_M",
        fileSizeBytes: 2_000_000_000,
        isMoe: false,
      },
      engine: {
        kind: "llama_cpp" as const,
        version: "b13091",
        backends: ["vulkan"],
      },
      workload: {
        goal: "fast" as const,
        workloadSignature: "p512_g128_r3",
        allowKvQualityLoss: false,
        extendedThermalTest: true,
        completed: true,
        throttlingDetected: true,
      },
      results: {
        defaultsPpTps: 80,
        defaultsTgTps: 10,
        heuristicPpTps: 82,
        heuristicTgTps: 11,
        chosenPpTps: 85,
        chosenTgTps: 12,
        tgDeltaVsDefaultsPercent: 20,
        ppDeltaVsDefaultsPercent: 6.25,
        defaultsWereAlreadyBest: false,
        heuristicWasAlreadyBest: false,
      },
      winningConfig: {
        threads: 6,
        gpuLayers: 0,
        ctxSize: 4096,
        batchSize: 512,
        ubatchSize: 512,
        flashAttn: "on" as const,
        cacheTypeK: "f16" as const,
        cacheTypeV: "f16" as const,
        noMmap: false,
        mlock: false,
        noOpOffload: false,
        cpuMoe: false,
        nCpuMoe: null,
      },
    };

    const { container: dialogWarnContainer } = render(
      <I18nextProvider i18n={i18n}>
        <ShareBenchReportDialog
          open={true}
          loading={false}
          data={{
            json: JSON.stringify(sampleReport, null, 2),
            report: sampleReport,
            suggested_filename: "speedia-bench-demo.json",
            warnings: ["throttling"],
          }}
          error={null}
          savedPath={null}
          onClose={vi.fn()}
          onSaveFile={vi.fn().mockResolvedValue(undefined)}
        />
      </I18nextProvider>,
    );
    await expectNoAxeViolations(dialogWarnContainer);
    cleanup();

    const cleanReport = {
      ...sampleReport,
      hardware: { ...sampleReport.hardware, powerState: "ac" as const },
      workload: { ...sampleReport.workload, throttlingDetected: false },
    };
    const { container: dialogCleanContainer } = render(
      <I18nextProvider i18n={i18n}>
        <ShareBenchReportDialog
          open={true}
          loading={false}
          data={{
            json: JSON.stringify(cleanReport, null, 2),
            report: cleanReport,
            suggested_filename: "speedia-bench-demo.json",
            warnings: [],
          }}
          error={null}
          savedPath={null}
          onClose={vi.fn()}
          onSaveFile={vi.fn().mockResolvedValue(undefined)}
        />
      </I18nextProvider>,
    );
    await expectNoAxeViolations(dialogCleanContainer);
    cleanup();

    const { container: tunerContainer } = render(
      <I18nextProvider i18n={i18n}>
        <main>
          <TunerPanel
            modelPath="C:\\models\\demo.gguf"
            hasAcceptedEngine={true}
            goal="fast"
            snapshot={{
              state: "completed",
              model_path: "C:\\models\\demo.gguf",
              goal: "fast",
              progress: null,
              cached_report_available: true,
              checkpoint: null,
              error: null,
              report: {
                schema: "speedia.tuner_report.v2",
                cache_key: {
                  model_fast_hash: "b".repeat(64),
                  quantization: "Q4_K_M",
                  engine_version: "b13091",
                  engine_backends: ["vulkan"],
                  hardware_hash: "a".repeat(64),
                  power_state: "ac",
                  goal: "fast",
                  allow_kv_quality_loss: false,
                  workload_signature: "p=512:n=128:r=3:ext=0",
                  baseline_reference: "llama_defaults",
                },
                cache_key_digest: "abc",
                from_cache: false,
                completed: true,
                budget_exhausted: false,
                selected_goal: "fast",
                model_name: "Demo",
                quantization: "Q4_K_M",
                engine_version: "b13091",
                power_state: "ac",
                extended_thermal_test: false,
                throttling_detected: false,
                elapsed_ms: 1000,
                baseline_config: SAMPLE_CONFIG,
                baseline_pp_tps: 80,
                baseline_tg_tps: 10,
                chosen_config: SAMPLE_CONFIG,
                chosen_pp_tps: 85,
                chosen_tg_tps: 12,
                tg_improvement_percent: 20,
                pp_improvement_percent: 6.25,
                heuristic_was_already_best: false,
                profiles: [],
                trials: [],
                alternatives: [],
                warnings: [],
              },
            }}
            onStartOptimize={vi.fn().mockResolvedValue(undefined)}
            onCancelOptimize={vi.fn().mockResolvedValue(undefined)}
            onDiscardCheckpoint={vi.fn().mockResolvedValue(undefined)}
            onClearCache={vi.fn().mockResolvedValue(undefined)}
            onSelectProfile={vi.fn().mockResolvedValue(undefined)}
            importedBenchSeed={{
              report: cleanReport,
              model_hash_matches: true,
              hardware_hash_matches: false,
              adjustments: ["Clamped threads from 16 to 12."],
            }}
            onImportBenchSeed={vi.fn().mockResolvedValue(undefined)}
            onClearBenchSeed={vi.fn()}
            onShareBenchReport={vi.fn().mockResolvedValue(undefined)}
          />
        </main>
      </I18nextProvider>,
    );
    await expectNoAxeViolations(tunerContainer);
  });
});
