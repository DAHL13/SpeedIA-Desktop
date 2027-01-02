// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { afterEach, describe, expect, it, vi } from "vitest";

import i18n from "../i18n";
import type {
  BenchReportExportResponse,
  EngineConfig,
  EngineRuntimeSnapshot,
  HardwareFingerprint,
  ImportedBenchReportPreview,
  ModelScanResult,
  ParamCatalog,
  ProfileCatalogResponse,
  SystemSafetySnapshot,
  TelemetrySample,
  TunerRuntimeSnapshot,
} from "../types/speedia";
import { AdvancedParamsPanel } from "./AdvancedParamsPanel";
import { DirectoryPermissionsBanner } from "./DirectoryPermissionsBanner";
import { EnginePanel } from "./EnginePanel";
import { ErrorBoundary } from "./ErrorBoundary";
import { FirstRunWizard } from "./FirstRunWizard";
import { ModelExplorerPanel } from "./ModelExplorerPanel";
import { SimpleModePanel } from "./SimpleModePanel";
import { SystemSafetyPanel } from "./SystemSafetyPanel";
import { TelemetryPanel } from "./TelemetryPanel";
import { TunerPanel } from "./TunerPanel";
import { AdvancedModeDialog } from "./ui/AdvancedModeDialog";
import { HeaderMenu } from "./ui/HeaderMenu";
import {
  BENCH_REPORT_ISSUE_URL,
  ShareBenchReportDialog,
} from "./ui/ShareBenchReportDialog";
import { WebPanelView } from "./WebPanelView";
import type { WebPanelTransport, WebStatusResponse } from "../api/types";

afterEach(() => {
  cleanup();
});

const SAMPLE_HW: HardwareFingerprint = {
  schema: "speedia.hardware.v1",
  cpu: {
    model: { status: "known", value: "Test CPU" },
    arch: "x86_64",
    physical_cores: { status: "known", value: 8 },
    logical_cores: { status: "known", value: 16 },
    instruction_sets: ["avx2"],
  },
  ram: {
    total_bytes: { status: "known", value: 32 * 1024 ** 3 },
    available_bytes: { status: "known", value: 20 * 1024 ** 3 },
    speed_mts: { status: "known", value: 3200 },
    channels: { status: "known", value: 2 },
    memory_type: { status: "known", value: "DDR4" },
    module_count: { status: "known", value: 2 },
  },
  gpus: [],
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
  threads: 8,
  gpu_layers: 32,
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
        en: "Number of CPU threads.",
        es: "Número de hilos de CPU.",
      },
      range: { min: 1, max: 128, step: 1 },
      options: [],
    },
  ],
};

describe("UI Component & Accessibility Tests (H3-13 / H3-14 / H3-15)", () => {
  it("SimpleModePanel supports WAI-ARIA radio keyboard navigation, roving tabIndex, and localized omitted flags", async () => {
    await i18n.changeLanguage("es");
    const onSelectProfile = vi.fn().mockResolvedValue(undefined);

    const { container } = render(
      <I18nextProvider i18n={i18n}>
        <SimpleModePanel
          modelPath="C:\\models\\demo.gguf"
          onModelPathChange={vi.fn()}
          onBrowseModel={vi.fn().mockResolvedValue(undefined)}
          onAnalyzeModel={vi.fn().mockResolvedValue(undefined)}
          plannerLoading={false}
          plannerError={null}
          plannerResult={null}
          selectedEngine={{
            id: "managed:1",
            label: "llama.cpp b13091",
            source: "managed_download",
            binary_path: "C:\\engines\\llama-server.exe",
            tag: "b13091",
            backend: "vulkan",
            asset_name: "llama-b13091-bin-win-vulkan-x64.zip",
            sha256: "a".repeat(64),
            companion_asset_name: null,
            companion_sha256: null,
            accepted: true,
          }}
          onAcceptEngine={vi.fn().mockResolvedValue(undefined)}
          onBrowseEngineBinary={vi.fn().mockResolvedValue(undefined)}
          onCheckReleases={vi.fn().mockResolvedValue(null)}
          onDownloadRelease={vi.fn().mockResolvedValue(null)}
          profilesResponse={SAMPLE_PROFILES}
          activeProfileId="builtin:fast"
          onSelectProfile={onSelectProfile}
          preview={{
            args: ["llama-server.exe", "-m", "demo.gguf"],
            command_line: "llama-server.exe -m demo.gguf",
            omitted_flags: [
              {
                param: "flash_attn",
                flag: "-fa",
                reason: "this build only supports boolean -fa without 'auto'",
                reason_code: "boolean_flash_attn_only",
              },
            ],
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
        />
      </I18nextProvider>,
    );

    const radios = screen.getAllByRole("radio");
    expect(radios).toHaveLength(3);
    expect(radios[0]).toHaveAttribute("aria-checked", "true");
    expect(radios[0]).toHaveAttribute("tabIndex", "0");
    expect(radios[1]).toHaveAttribute("tabIndex", "-1");
    expect(radios[2]).toHaveAttribute("tabIndex", "-1");

    fireEvent.keyDown(radios[0], { key: "ArrowRight" });
    expect(onSelectProfile).toHaveBeenCalledWith("builtin:long_context");

    fireEvent.keyDown(radios[0], { key: "ArrowLeft" });
    expect(onSelectProfile).toHaveBeenCalledWith("builtin:lightweight");

    fireEvent.keyDown(radios[0], { key: "End" });
    expect(onSelectProfile).toHaveBeenCalledWith("builtin:lightweight");

    // Command box is keyboard-focusable for scrolling and exposed as a named region
    const cmdBox = container.querySelector(".command-box");
    expect(cmdBox).toHaveAttribute("tabIndex", "0");
    expect(cmdBox).toHaveAttribute("role", "region");
    expect(cmdBox).toHaveAttribute("aria-label");

    // Omitted flag reason is localized in Spanish
    expect(
      screen.getByText(/esta compilación solo admite -fa booleano/i),
    ).toBeInTheDocument();
  });

  it("AdvancedParamsPanel renders a single label per boolean checkbox and wires aria-describedby", async () => {
    await i18n.changeLanguage("es");
    const onDraftChange = vi.fn();

    const { container } = render(
      <I18nextProvider i18n={i18n}>
        <AdvancedParamsPanel
          lang="es"
          catalog={SAMPLE_CATALOG}
          profilesResponse={SAMPLE_PROFILES}
          activeProfileId="builtin:fast"
          draftConfig={{ ...SAMPLE_CONFIG, threads: 4 }}
          supportedFlags={null}
          preview={null}
          snapshot={null}
          busyAction={false}
          hasAcceptedEngine={true}
          modelPath="C:\\models\\demo.gguf"
          onDraftChange={onDraftChange}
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
      </I18nextProvider>,
    );

    const mlockLabels = container.querySelectorAll(
      'label[for="catalog-param-mlock"]',
    );
    expect(mlockLabels).toHaveLength(1);

    const mlockInput = container.querySelector("#catalog-param-mlock");
    expect(mlockInput).not.toBeNull();
    expect(mlockInput).toHaveAttribute(
      "aria-describedby",
      "catalog-param-mlock-desc",
    );
    expect(
      container.querySelector("#catalog-param-mlock-desc"),
    ).toHaveTextContent("Mantiene el modelo fijado en RAM.");

    fireEvent.click(mlockInput!);
    expect(onDraftChange).toHaveBeenCalledWith(
      expect.objectContaining({ mlock: true }),
    );

    const diffWrap = container.querySelector(".diff-table-wrap");
    expect(diffWrap).not.toBeNull();
    expect(diffWrap).toHaveAttribute("tabIndex", "0");
    expect(diffWrap).toHaveAttribute("role", "region");
    expect(diffWrap).toHaveAttribute("aria-label");

    const advCmdBox = container.querySelector(".command-box");
    expect(advCmdBox).not.toBeNull();
    expect(advCmdBox).toHaveAttribute("tabIndex", "0");
    expect(advCmdBox).toHaveAttribute("role", "region");
    expect(advCmdBox).toHaveAttribute("aria-label");
  });

  it("TunerPanel uses h2 when non-compact, h3 when compact, and renders Spanish report & .diff-table-wrap", async () => {
    await i18n.changeLanguage("es");

    const completedSnapshot: TunerRuntimeSnapshot = {
      state: "completed",
      model_path: "C:\\models\\demo.gguf",
      goal: "fast",
      progress: null,
      cached_report_available: true,
      checkpoint: null,
      error: null,
      report: {
        schema: "speedia.tuner_report.v1",
        cache_key: {
          model_fast_hash: "fast",
          quantization: "Q4_K_M",
          engine_version: "b13091",
          engine_backends: ["cpu"],
          hardware_hash: "hw",
          power_state: "ac",
          goal: "fast",
          allow_kv_quality_loss: false,
          workload_signature: "pp512:tg128:r3",
          baseline_reference: "defaults",
        },
        cache_key_digest: "abc",
        from_cache: false,
        completed: true,
        budget_exhausted: true,
        selected_goal: "fast",
        model_name: "Demo",
        quantization: "Q4_K_M",
        engine_version: "b13091",
        power_state: "ac",
        extended_thermal_test: false,
        throttling_detected: true,
        elapsed_ms: 4000,
        baseline_config: SAMPLE_CONFIG,
        baseline_pp_tps: 200,
        baseline_tg_tps: 30,
        chosen_config: SAMPLE_CONFIG,
        chosen_pp_tps: 250,
        chosen_tg_tps: 40,
        tg_improvement_percent: 33.3,
        pp_improvement_percent: 25,
        heuristic_was_already_best: false,
        profiles: [
          {
            profile: {
              ...SAMPLE_PROFILES.profiles[0].profile,
              bench_result: {
                schema: "speedia.bench_result.v1",
                config: SAMPLE_CONFIG,
                pp_tokens_per_sec: 250,
                tg_tokens_per_sec: 40,
                repetitions: 3,
                power_state: "ac",
                engine_version: "b13091",
                is_estimated: false,
              },
            },
            recommended_priority: "above_normal",
            estimated_only: false,
            plan: {
              schema: "speedia.memory_plan.v1",
              fits: true,
              status: "fits",
              target_ctx: 4096,
              max_context_tokens: 8192,
              kv_cache_type: "f16",
              kv_is_upper_bound: true,
              ram: {
                total_bytes: 32e9,
                available_bytes: 20e9,
                budget_bytes: 18e9,
                model_weights_bytes: 4e9,
                kv_cache_bytes: 5e8,
                compute_buffers_bytes: 5e8,
                os_reserve_bytes: 2e9,
                required_bytes: 5e9,
                fits: true,
              },
              vram: null,
              recommendations: {
                suggested_mmap: true,
                suggested_mlock: false,
                suggested_gpu_layers: null,
                suggested_cpu_moe: false,
              },
              alternatives: [],
              warnings: [],
            },
          },
          {
            profile: {
              ...SAMPLE_PROFILES.profiles[2].profile,
              bench_result: {
                schema: "speedia.bench_result.v1",
                config: SAMPLE_CONFIG,
                pp_tokens_per_sec: 190,
                tg_tokens_per_sec: 34,
                repetitions: 3,
                power_state: "ac",
                engine_version: "b13091",
                is_estimated: true,
              },
            },
            recommended_priority: "normal",
            estimated_only: true,
            plan: {
              schema: "speedia.memory_plan.v1",
              fits: true,
              status: "fits",
              target_ctx: 2048,
              max_context_tokens: 8192,
              kv_cache_type: "f16",
              kv_is_upper_bound: true,
              ram: {
                total_bytes: 32e9,
                available_bytes: 20e9,
                budget_bytes: 18e9,
                model_weights_bytes: 4e9,
                kv_cache_bytes: 2e8,
                compute_buffers_bytes: 5e8,
                os_reserve_bytes: 2e9,
                required_bytes: 4.7e9,
                fits: true,
              },
              vram: null,
              recommendations: {
                suggested_mmap: true,
                suggested_mlock: false,
                suggested_gpu_layers: null,
                suggested_cpu_moe: false,
              },
              alternatives: [],
              warnings: [],
            },
          },
        ],
        trials: [
          {
            step: "threads",
            candidate_label: "Threads: -t 8",
            config: SAMPLE_CONFIG,
            measurement: {
              pp_tokens_per_sec: 250,
              tg_tokens_per_sec: 40,
              pp_samples: [250],
              tg_samples: [40],
              repetitions: 1,
              n_prompt: 128,
              n_gen: 64,
              warmup_discarded: false,
              elapsed_ms: 100,
              throttling_detected: false,
              build_number: 13091,
              build_commit: null,
              backends: "Vulkan",
            },
            outcome: "accepted",
            tg_delta_percent: 33.3,
            pp_delta_percent: 25,
            note: null,
          },
        ],
        alternatives: [
          {
            kind: "cpu_only_fallback",
            label: "CPU-only (-ngl 0): 12.0 tok/s gen (80 tok/s prompt)",
            quantization: null,
            estimated_tg_tps: 12,
            estimated_pp_tps: 80,
            estimated_size_bytes: null,
            max_context_tokens: 4096,
            is_measured: true,
            fits: true,
          },
        ],
        warnings: [
          "Time budget (120s) reached; finalized using best measured configuration so far.",
        ],
      },
    };

    const { container, rerender } = render(
      <I18nextProvider i18n={i18n}>
        <TunerPanel
          compact={false}
          modelPath="C:\\models\\demo.gguf"
          hasAcceptedEngine={true}
          goal="fast"
          snapshot={completedSnapshot}
          onStartOptimize={vi.fn().mockResolvedValue(undefined)}
          onCancelOptimize={vi.fn().mockResolvedValue(undefined)}
          onDiscardCheckpoint={vi.fn().mockResolvedValue(undefined)}
          onClearCache={vi.fn().mockResolvedValue(undefined)}
          onSelectProfile={vi.fn().mockResolvedValue(undefined)}
        />
      </I18nextProvider>,
    );

    expect(
      screen.getByRole("heading", { level: 2, name: /Optimización automática/i }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("heading", { level: 3, name: /Perfiles generados/i }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("heading", {
        level: 3,
        name: /Alternativas y estimaciones/i,
      }),
    ).toBeInTheDocument();
    expect(container.querySelectorAll("h4")).toHaveLength(0);
    expect(screen.getByText(/presupuesto de tiempo \(120 s\)/i)).toBeInTheDocument();
    expect(screen.getByText(/Solo CPU \(-ngl 0\)/i)).toBeInTheDocument();
    expect(screen.getByText(/40\.0 tok\/s · lectura 250/i)).toBeInTheDocument();
    expect(screen.getByText(/~34\.0 tok\/s · lectura ~190/i)).toBeInTheDocument();
    expect(screen.getAllByText(/^Medido$/i).length).toBeGreaterThanOrEqual(1);
    expect(screen.getAllByText(/^Estimado$/i).length).toBeGreaterThanOrEqual(1);

    fireEvent.click(screen.getByRole("button", { name: /Ver detalle de pruebas/i }));
    const wrap = container.querySelector(".diff-table-wrap");
    expect(wrap).toHaveAttribute("tabIndex", "0");
    expect(screen.getByText("Hilos: -t 8")).toBeInTheDocument();

    rerender(
      <I18nextProvider i18n={i18n}>
        <TunerPanel
          compact={true}
          modelPath="C:\\models\\demo.gguf"
          hasAcceptedEngine={true}
          goal="fast"
          snapshot={completedSnapshot}
          onStartOptimize={vi.fn().mockResolvedValue(undefined)}
          onCancelOptimize={vi.fn().mockResolvedValue(undefined)}
          onDiscardCheckpoint={vi.fn().mockResolvedValue(undefined)}
          onClearCache={vi.fn().mockResolvedValue(undefined)}
          onSelectProfile={vi.fn().mockResolvedValue(undefined)}
        />
      </I18nextProvider>,
    );
    expect(
      screen.getByRole("heading", { level: 3, name: /Optimización automática/i }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("heading", { level: 4, name: /Perfiles generados/i }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("heading", {
        level: 4,
        name: /Alternativas y estimaciones/i,
      }),
    ).toBeInTheDocument();
  });

  it("SystemSafetyPanel localizes priorities and dry-run log in Spanish and locks dry-run while active", async () => {
    await i18n.changeLanguage("es");

    const safety: SystemSafetySnapshot = {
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
      pending_journal_entries: [
        {
          id: "e1",
          created_at_unix_ms: 1,
          owner_pid: 1000,
          engine_pid: 4321,
          action: {
            kind: "process_priority",
            pid: 4321,
            original_priority: "normal",
            target_priority: "high",
          },
        },
      ],
      journal_error: null,
      last_applied: null,
      last_recovery: null,
      recovery_dismissed: true,
      runtime_warnings: [],
      dry_run_log: [
        {
          timestamp_unix_ms: 100,
          phase: "apply",
          description:
            "[dry-run] Would journal and set process priority of PID 4321 to 'above_normal'.",
        },
      ],
    };

    const { container } = render(
      <I18nextProvider i18n={i18n}>
        <SystemSafetyPanel
          safety={safety}
          engineActive={true}
          onSafetyChange={vi.fn()}
          onRefresh={vi.fn().mockResolvedValue(undefined)}
        />
      </I18nextProvider>,
    );

    expect(
      screen.getByText(/PID 4321 \(Normal -> Alta\)/i),
    ).toBeInTheDocument();
    expect(
      screen.getByText(/\[dry-run\].*Por encima de lo normal \(Recomendada\)/i),
    ).toBeInTheDocument();

    const dryRunBox = container.querySelector(".dry-run-log");
    expect(dryRunBox).toHaveAttribute("tabIndex", "0");

    const checkboxes = screen.getAllByRole("checkbox");
    const dryRunCheckbox = checkboxes[checkboxes.length - 1];
    expect(dryRunCheckbox).toBeDisabled();
  });

  it("EnginePanel displays localized last_note even while the engine is running", async () => {
    await i18n.changeLanguage("es");

    const snapshot: EngineRuntimeSnapshot = {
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
      idle_timeout_secs: 600,
      idle_remaining_secs: null,
      last_note:
        "Automatic idle unload suspended: /slots endpoint returned HTTP 501 (cannot verify active inference).",
      last_note_code: {
        kind: "idle_unload_suspended_slots_http",
        status_code: 501,
      },
      log_file_path: "C:\\logs\\llama-server.log",
      safety_warnings: [],
    };

    render(
      <I18nextProvider i18n={i18n}>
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
          idleMinutes="10"
          onIdleMinutesChange={vi.fn()}
          autoRestart={false}
          onAutoRestartChange={vi.fn()}
          maxRestarts="2"
          onMaxRestartsChange={vi.fn()}
          snapshot={snapshot}
          logs={[]}
          logFilePath="C:\\logs\\llama-server.log"
          onRefreshLogs={vi.fn().mockResolvedValue(undefined)}
          onClearLogs={vi.fn().mockResolvedValue(undefined)}
          errorMsg={null}
        />
      </I18nextProvider>,
    );

    expect(
      screen.getByText(/Descarga automática por inactividad suspendida.*501/i),
    ).toBeInTheDocument();
  });

  it("DirectoryPermissionsBanner displays directory path and owner SID warning and can be dismissed", async () => {
    await i18n.changeLanguage("es");
    const onDismiss = vi.fn();

    render(
      <I18nextProvider i18n={i18n}>
        <DirectoryPermissionsBanner
          warnings={[
            {
              code: "directory_permissions_failed",
              message:
                "SpeedIA data directory 'D:\\SpeedIA\\data\\config' is owned by unexpected Windows SID 'S-1-5-21-999-1002' (expected 'S-1-5-21-111-1001'); skipping owner-only ACL update.",
            },
          ]}
          onDismiss={onDismiss}
        />
      </I18nextProvider>,
    );

    const alert = screen.getByRole("alert");
    expect(alert).toHaveTextContent(/D:\\SpeedIA\\data\\config/);
    expect(alert).toHaveTextContent(/S-1-5-21-999-1002/);
    fireEvent.click(screen.getByRole("button", { name: /Entendido/i }));
    expect(onDismiss).toHaveBeenCalledTimes(1);
  });

  it("TunerPanel reflects and locks checkpoint options on remount and requires confirmation to discard", async () => {
    await i18n.changeLanguage("es");
    const onStartOptimize = vi.fn().mockResolvedValue(undefined);
    const onDiscardCheckpoint = vi.fn().mockResolvedValue(undefined);

    const checkpointSnapshot: TunerRuntimeSnapshot = {
      state: "cancelled",
      model_path: "C:\\models\\demo.gguf",
      goal: "long_context",
      progress: null,
      report: null,
      cached_report_available: false,
      checkpoint: {
        model_path: "C:\\models\\demo.gguf",
        completed_trials: 4,
        elapsed_secs: 42,
        best_tg_tps: 38.5,
        best_pp_tps: 210.0,
        compatible: true,
        options: {
          goal: "long_context",
          time_budget_secs: 900,
          allow_kv_quality_loss: true,
          extended_thermal_test: true,
        },
      },
      error: null,
    };

    const { rerender } = render(
      <I18nextProvider i18n={i18n}>
        <TunerPanel
          compact={false}
          modelPath="C:\\models\\demo.gguf"
          hasAcceptedEngine={true}
          goal="fast"
          snapshot={checkpointSnapshot}
          onStartOptimize={onStartOptimize}
          onCancelOptimize={vi.fn().mockResolvedValue(undefined)}
          onDiscardCheckpoint={onDiscardCheckpoint}
          onClearCache={vi.fn().mockResolvedValue(undefined)}
          onSelectProfile={vi.fn().mockResolvedValue(undefined)}
        />
      </I18nextProvider>,
    );

    const budgetInput = screen.getByLabelText(/Presupuesto de tiempo/i);
    const kvCheckbox = screen.getByLabelText(/Probar caché KV q8_0/i);
    const thermalCheckbox = screen.getByLabelText(/Prueba térmica extendida/i);

    expect(budgetInput).toHaveValue(15);
    expect(budgetInput).toBeDisabled();
    expect(kvCheckbox).toBeChecked();
    expect(kvCheckbox).toBeDisabled();
    expect(thermalCheckbox).toBeChecked();
    expect(thermalCheckbox).toBeDisabled();
    expect(
      screen.getByText(/opciones están bloqueadas para coincidir/i),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /Reanudar \(4/i }));
    expect(onStartOptimize).toHaveBeenCalledWith({
      time_budget_secs: 900,
      time_budget_explicit: true,
      allow_kv_quality_loss: true,
      extended_thermal_test: true,
      force_rerun: false,
      resume: true,
    });

    // Discard requires explicit confirmation before invoking onDiscardCheckpoint
    fireEvent.click(
      screen.getByRole("button", { name: /Descartar punto de control/i }),
    );
    expect(onDiscardCheckpoint).not.toHaveBeenCalled();
    expect(screen.getByRole("alert")).toHaveTextContent(/4 pruebas completadas/i);

    fireEvent.click(screen.getByRole("button", { name: /Conservar/i }));
    expect(onDiscardCheckpoint).not.toHaveBeenCalled();

    fireEvent.click(
      screen.getByRole("button", { name: /Descartar punto de control/i }),
    );
    fireEvent.click(screen.getByRole("button", { name: /Sí, descartar/i }));
    expect(onDiscardCheckpoint).toHaveBeenCalledTimes(1);

    // Once checkpoint is cleared, options become editable again
    rerender(
      <I18nextProvider i18n={i18n}>
        <TunerPanel
          compact={false}
          modelPath="C:\\models\\demo.gguf"
          hasAcceptedEngine={true}
          goal="fast"
          snapshot={{ ...checkpointSnapshot, state: "idle", checkpoint: null }}
          onStartOptimize={onStartOptimize}
          onCancelOptimize={vi.fn().mockResolvedValue(undefined)}
          onDiscardCheckpoint={onDiscardCheckpoint}
          onClearCache={vi.fn().mockResolvedValue(undefined)}
          onSelectProfile={vi.fn().mockResolvedValue(undefined)}
        />
      </I18nextProvider>,
    );
    expect(screen.getByLabelText(/Presupuesto de tiempo/i)).toBeEnabled();
    expect(screen.getByLabelText(/Probar caché KV q8_0/i)).toBeEnabled();
    expect(screen.getByLabelText(/Prueba térmica extendida/i)).toBeEnabled();
  });

  it("ModelExplorerPanel filters, sorts, labels measured/partial/estimated models, and wires Optimize & Launch", async () => {
    await i18n.changeLanguage("es");
    const onOptimize = vi.fn().mockResolvedValue(undefined);
    const onLaunch = vi.fn().mockResolvedValue(undefined);
    const onRemoveFolder = vi.fn().mockResolvedValue(undefined);

    const scanResult: ModelScanResult = {
      folders: ["C:\\Modelos"],
      models: [
        {
          path: "C:\\Modelos\\Llama-3.2-3B-Instruct-Q4_K_M.gguf",
          folder: "C:\\Modelos",
          name: "Llama 3.2 3B Instruct",
          file_name: "Llama-3.2-3B-Instruct-Q4_K_M.gguf",
          total_size_bytes: 2_019_377_696,
          fast_hash: "hash3b",
          architecture: "llama",
          quantization: "q4_k_m",
          quantization_label: "Q4_K_M",
          parameter_label: "3B",
          architecture_kind: { kind: "dense" },
          max_context_tokens: 131072,
          fit_max_context_tokens: 96967,
          multipart: { status: "single_file" },
          fit_status: "fits",
          fits: true,
          performance: {
            source: "measured",
            tg_tokens_per_sec: 20.4,
            pp_tokens_per_sec: 126.5,
            goal: "fast",
            is_estimated: false,
          },
          modified_unix_secs: 1700000000,
        },
        {
          path: "C:\\Modelos\\gpt-oss-20b-MXFP4.gguf",
          folder: "C:\\Modelos",
          name: "gpt-oss-20b",
          file_name: "gpt-oss-20b-MXFP4.gguf",
          total_size_bytes: 12_109_566_624,
          fast_hash: "hash20b",
          architecture: "gpt-oss",
          quantization: "mxfp4_moe",
          quantization_label: "MXFP4_MOE",
          parameter_label: "32x2.4B",
          architecture_kind: {
            kind: "moe",
            expert_count: 32,
            expert_used_count: 4,
          },
          max_context_tokens: 131072,
          fit_max_context_tokens: 21118,
          multipart: { status: "single_file" },
          fit_status: "fits_tight",
          fits: true,
          performance: {
            source: "estimated",
            tg_tokens_per_sec: 13.0,
            effective_bandwidth_gbps: 40.4,
            active_bytes_per_token: 3_103_076_000,
            efficiency_factor: 0.79,
          },
          modified_unix_secs: 1700000000,
        },
      ],
      folder_errors: [
        {
          folder: "C:\\NoExiste",
          code: "not_found",
          message: "Not found",
        },
      ],
      warnings: [],
      scanned_files: 2,
      cancelled: false,
      timed_out: false,
      truncated_file_limit: false,
      scanned_at_unix_ms: 1700000000000,
    };

    render(
      <I18nextProvider i18n={i18n}>
        <ModelExplorerPanel
          scanResult={scanResult}
          scanning={false}
          errorMsg={null}
          selectedModelPath=""
          busyAction={false}
          tunerRunning={false}
          onAddFolder={vi.fn().mockResolvedValue(undefined)}
          onRemoveFolder={onRemoveFolder}
          onRescan={vi.fn().mockResolvedValue(undefined)}
          onSelectModel={vi.fn()}
          onOptimizeModel={onOptimize}
          onLaunchModel={onLaunch}
        />
      </I18nextProvider>,
    );

    expect(screen.getByText("Llama 3.2 3B Instruct")).toBeInTheDocument();
    expect(screen.getByText("gpt-oss-20b")).toBeInTheDocument();
    expect(screen.getByText("20.4 tok/s")).toBeInTheDocument();
    expect(screen.getByText("~13.0 tok/s [estimado]")).toBeInTheDocument();
    expect(
      screen.getByText(/Estimación orientativa por ancho de banda de RAM/i),
    ).toBeInTheDocument();
    expect(screen.getByText(/MoE 4\/32 activos/i)).toBeInTheDocument();
    expect(
      screen.getByText(/Carpeta no encontrada: C:\\NoExiste/i),
    ).toBeInTheDocument();

    // Filter to measured only
    fireEvent.change(screen.getByLabelText(/Rendimiento/i), {
      target: { value: "measured" },
    });
    expect(screen.getByText("Llama 3.2 3B Instruct")).toBeInTheDocument();
    expect(screen.queryByText("gpt-oss-20b")).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /^Optimizar$/i }));
    expect(onOptimize).toHaveBeenCalledWith(
      "C:\\Modelos\\Llama-3.2-3B-Instruct-Q4_K_M.gguf",
    );

    fireEvent.click(screen.getByRole("button", { name: /^Lanzar$/i }));
    expect(onLaunch).toHaveBeenCalledWith(
      "C:\\Modelos\\Llama-3.2-3B-Instruct-Q4_K_M.gguf",
    );
  });

  it("ModelExplorerPanel shows dedicated GPU unavailable reason in Spanish and English (E6-02)", async () => {
    const scanResult: ModelScanResult = {
      folders: ["C:\\Modelos"],
      models: [
        {
          path: "C:\\Modelos\\Llama-3.2-3B-Instruct-Q4_K_M.gguf",
          folder: "C:\\Modelos",
          name: "Llama 3.2 3B Instruct",
          file_name: "Llama-3.2-3B-Instruct-Q4_K_M.gguf",
          total_size_bytes: 2_019_377_696,
          fast_hash: "hash3b",
          architecture: "llama",
          quantization: "q4_k_m",
          quantization_label: "Q4_K_M",
          parameter_label: "3B",
          architecture_kind: { kind: "dense" },
          max_context_tokens: 131072,
          fit_max_context_tokens: 96967,
          multipart: { status: "single_file" },
          fit_status: "fits",
          fits: true,
          performance: {
            source: "unavailable",
            reason_code: "dedicated_gpu_offload",
            reason: "Cannot estimate with dedicated GPU offload.",
          },
          modified_unix_secs: 1700000000,
        },
      ],
      folder_errors: [],
      warnings: [],
      scanned_files: 1,
      cancelled: false,
      timed_out: false,
      truncated_file_limit: false,
      scanned_at_unix_ms: 1700000000000,
    };

    await i18n.changeLanguage("es");
    const { rerender } = render(
      <I18nextProvider i18n={i18n}>
        <ModelExplorerPanel
          scanResult={scanResult}
          scanning={false}
          errorMsg={null}
          selectedModelPath=""
          busyAction={false}
          tunerRunning={false}
          onAddFolder={vi.fn().mockResolvedValue(undefined)}
          onRemoveFolder={vi.fn().mockResolvedValue(undefined)}
          onRescan={vi.fn().mockResolvedValue(undefined)}
          onSelectModel={vi.fn()}
          onOptimizeModel={vi.fn().mockResolvedValue(undefined)}
          onLaunchModel={vi.fn().mockResolvedValue(undefined)}
        />
      </I18nextProvider>,
    );
    expect(
      screen.getByText(/No se puede estimar con GPU dedicada/i),
    ).toBeInTheDocument();

    await i18n.changeLanguage("en");
    rerender(
      <I18nextProvider i18n={i18n}>
        <ModelExplorerPanel
          scanResult={scanResult}
          scanning={false}
          errorMsg={null}
          selectedModelPath=""
          busyAction={false}
          tunerRunning={false}
          onAddFolder={vi.fn().mockResolvedValue(undefined)}
          onRemoveFolder={vi.fn().mockResolvedValue(undefined)}
          onRescan={vi.fn().mockResolvedValue(undefined)}
          onSelectModel={vi.fn()}
          onOptimizeModel={vi.fn().mockResolvedValue(undefined)}
          onLaunchModel={vi.fn().mockResolvedValue(undefined)}
        />
      </I18nextProvider>,
    );
    expect(
      screen.getByText(/Cannot estimate with dedicated GPU offload/i),
    ).toBeInTheDocument();
  });

  it("ModelExplorerPanel labels measured_other_power_state in Spanish and English (E6-03)", async () => {
    const scanResult: ModelScanResult = {
      folders: ["C:\\Modelos"],
      models: [
        {
          path: "C:\\Modelos\\Llama-3.2-3B-Instruct-Q4_K_M.gguf",
          folder: "C:\\Modelos",
          name: "Llama 3.2 3B Instruct",
          file_name: "Llama-3.2-3B-Instruct-Q4_K_M.gguf",
          total_size_bytes: 2_019_377_696,
          fast_hash: "hash3b",
          architecture: "llama",
          quantization: "q4_k_m",
          quantization_label: "Q4_K_M",
          parameter_label: "3B",
          architecture_kind: { kind: "dense" },
          max_context_tokens: 131072,
          fit_max_context_tokens: 96967,
          multipart: { status: "single_file" },
          fit_status: "fits",
          fits: true,
          performance: {
            source: "measured_other_power_state",
            tg_tokens_per_sec: 19.9,
            pp_tokens_per_sec: 121.0,
            goal: "fast",
            power_state: "battery",
          },
          modified_unix_secs: 1700000000,
        },
        {
          path: "C:\\Modelos\\gpt-oss-20b-MXFP4.gguf",
          folder: "C:\\Modelos",
          name: "gpt-oss-20b",
          file_name: "gpt-oss-20b-MXFP4.gguf",
          total_size_bytes: 12_109_566_624,
          fast_hash: "hash20b",
          architecture: "gpt-oss",
          quantization: "mxfp4_moe",
          quantization_label: "MXFP4_MOE",
          parameter_label: "32x2.4B",
          architecture_kind: {
            kind: "moe",
            expert_count: 32,
            expert_used_count: 4,
          },
          max_context_tokens: 131072,
          fit_max_context_tokens: 21118,
          multipart: { status: "single_file" },
          fit_status: "fits_tight",
          fits: true,
          performance: {
            source: "measured_other_power_state",
            tg_tokens_per_sec: 13.5,
            pp_tokens_per_sec: 80.6,
            goal: "fast",
            power_state: "ac",
          },
          modified_unix_secs: 1700000000,
        },
      ],
      folder_errors: [],
      warnings: [],
      scanned_files: 2,
      cancelled: false,
      timed_out: false,
      truncated_file_limit: false,
      scanned_at_unix_ms: 1700000000000,
    };

    await i18n.changeLanguage("es");
    const { rerender } = render(
      <I18nextProvider i18n={i18n}>
        <ModelExplorerPanel
          scanResult={scanResult}
          scanning={false}
          errorMsg={null}
          selectedModelPath=""
          busyAction={false}
          tunerRunning={false}
          onAddFolder={vi.fn().mockResolvedValue(undefined)}
          onRemoveFolder={vi.fn().mockResolvedValue(undefined)}
          onRescan={vi.fn().mockResolvedValue(undefined)}
          onSelectModel={vi.fn()}
          onOptimizeModel={vi.fn().mockResolvedValue(undefined)}
          onLaunchModel={vi.fn().mockResolvedValue(undefined)}
        />
      </I18nextProvider>,
    );
    expect(screen.getByText("19.9 tok/s")).toBeInTheDocument();
    expect(screen.getByText("Medido con batería")).toBeInTheDocument();
    expect(screen.getByText("Medido con corriente")).toBeInTheDocument();

    await i18n.changeLanguage("en");
    rerender(
      <I18nextProvider i18n={i18n}>
        <ModelExplorerPanel
          scanResult={scanResult}
          scanning={false}
          errorMsg={null}
          selectedModelPath=""
          busyAction={false}
          tunerRunning={false}
          onAddFolder={vi.fn().mockResolvedValue(undefined)}
          onRemoveFolder={vi.fn().mockResolvedValue(undefined)}
          onRescan={vi.fn().mockResolvedValue(undefined)}
          onSelectModel={vi.fn()}
          onOptimizeModel={vi.fn().mockResolvedValue(undefined)}
          onLaunchModel={vi.fn().mockResolvedValue(undefined)}
        />
      </I18nextProvider>,
    );
    expect(screen.getByText("Measured on battery")).toBeInTheDocument();
    expect(screen.getByText("Measured on AC power")).toBeInTheDocument();
  });

  it("TelemetryPanel displays available metrics, unavailable reasons, chart, and idle badge", async () => {
    await i18n.changeLanguage("es");
    const onToggle = vi.fn();

    const sample: TelemetrySample = {
      timestamp_unix_ms: 1700000000000,
      engine_status: {
        state: "running",
        pid: 4242,
        endpoint: "http://127.0.0.1:8080",
      },
      engine_pid: 4242,
      system_cpu_percent: { status: "known", value: 34.5 },
      system_ram_used_bytes: { status: "known", value: 16 * 1024 ** 3 },
      system_ram_total_bytes: { status: "known", value: 32 * 1024 ** 3 },
      engine_cpu_percent: 22.0,
      engine_ram_bytes: 2 * 1024 ** 3,
      tokens_per_sec: { status: "known", value: 20.4 },
      prompt_tokens_per_sec: { status: "known", value: 126.5 },
      tokens_unavailable_code: null,
      requests_processing: 1,
      hardware: {
        gpu_name: "AMD Radeon (TM) Graphics",
        gpu_utilization_percent: { status: "known", value: 15.0 },
        gpu_vram_used_bytes: { status: "known", value: 1024 ** 3 },
        gpu_vram_total_bytes: { status: "known", value: 2 * 1024 ** 3 },
        gpu_temperature_celsius: {
          status: "unknown",
          reason: "Requires NVML",
        },
        gpu_temperature_unavailable_code: "gpu_temperature_unavailable",
        system_temperature_celsius: { status: "known", value: 64.1 },
        gpu_source: "windows_pdh",
        temperature_source: "windows_acpi_thermal_zone",
      },
    };

    const { rerender } = render(
      <I18nextProvider i18n={i18n}>
        <TelemetryPanel
          visible={false}
          onToggleVisible={onToggle}
          engineActive={false}
          snapshot={null}
          samples={[]}
        />
      </I18nextProvider>,
    );

    expect(screen.getByText(/En reposo \(sin sondeo\)/i)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /Mostrar telemetría/i }));
    expect(onToggle).toHaveBeenCalledTimes(1);

    rerender(
      <I18nextProvider i18n={i18n}>
        <TelemetryPanel
          visible={true}
          onToggleVisible={onToggle}
          engineActive={true}
          snapshot={null}
          samples={[sample]}
        />
      </I18nextProvider>,
    );

    expect(screen.getByText("20.4 tok/s")).toBeInTheDocument();
    expect(screen.getByText("34.5%")).toBeInTheDocument();
    expect(screen.getByText("64.1 °C")).toBeInTheDocument();
    expect(screen.getByText(/No disponible en este equipo/i)).toBeInTheDocument();
    expect(screen.getByText(/requiere NVIDIA NVML/i)).toBeInTheDocument();
    expect(
      screen.getByRole("img", { name: /Gráfica de telemetría reciente/i }),
    ).toBeInTheDocument();
  });

  it("TelemetryPanel labels ACPI thermal zone without CPU/GPU and shows explanation (E6-04)", async () => {
    const sample: TelemetrySample = {
      timestamp_unix_ms: 1700000000000,
      engine_status: { state: "stopped" },
      engine_pid: null,
      system_cpu_percent: { status: "known", value: 12.0 },
      system_ram_used_bytes: { status: "known", value: 8 * 1024 ** 3 },
      system_ram_total_bytes: { status: "known", value: 32 * 1024 ** 3 },
      engine_cpu_percent: null,
      engine_ram_bytes: null,
      tokens_per_sec: { status: "unknown", reason: "Engine stopped" },
      prompt_tokens_per_sec: { status: "unknown", reason: "Engine stopped" },
      tokens_unavailable_code: "engine_not_running",
      requests_processing: null,
      hardware: {
        gpu_name: "AMD Radeon (TM) Graphics",
        gpu_utilization_percent: { status: "known", value: 4.0 },
        gpu_vram_used_bytes: { status: "known", value: 512 * 1024 ** 2 },
        gpu_vram_total_bytes: { status: "known", value: 2 * 1024 ** 3 },
        gpu_temperature_celsius: {
          status: "unknown",
          reason: "Requires NVML",
        },
        gpu_temperature_unavailable_code: "gpu_temperature_unavailable",
        system_temperature_celsius: { status: "known", value: 62.5 },
        gpu_source: "windows_pdh",
        temperature_source: "windows_acpi_thermal_zone",
      },
    };

    await i18n.changeLanguage("es");
    const { rerender } = render(
      <I18nextProvider i18n={i18n}>
        <TelemetryPanel
          visible={true}
          onToggleVisible={vi.fn()}
          engineActive={false}
          snapshot={null}
          samples={[sample]}
        />
      </I18nextProvider>,
    );

    const esLabel = screen.getByText(/Temperatura de zona térmica del sistema/i);
    expect(esLabel.textContent).not.toMatch(/\b(CPU|GPU)\b/i);
    expect(screen.getByText(/no es la de la CPU ni la de la GPU|no corresponde a un sensor dedicado de CPU ni GPU/i)).toBeInTheDocument();

    await i18n.changeLanguage("en");
    rerender(
      <I18nextProvider i18n={i18n}>
        <TelemetryPanel
          visible={true}
          onToggleVisible={vi.fn()}
          engineActive={false}
          snapshot={null}
          samples={[sample]}
        />
      </I18nextProvider>,
    );

    const enLabel = screen.getByText(/System thermal zone temperature/i);
    expect(enLabel.textContent).not.toMatch(/\b(CPU|GPU)\b/i);
    expect(screen.getByText(/not a dedicated CPU or GPU sensor/i)).toBeInTheDocument();

    // Unavailable system thermal zone still reports "Not available on this device" with reason.
    const unavailableSample: TelemetrySample = {
      ...sample,
      hardware: {
        ...sample.hardware,
        system_temperature_celsius: {
          status: "unknown",
          reason: "No ACPI thermal zone exposed",
        },
        system_temperature_unavailable_code: "system_temperature_unavailable",
        temperature_source: null,
      },
    };
    await i18n.changeLanguage("es");
    rerender(
      <I18nextProvider i18n={i18n}>
        <TelemetryPanel
          visible={true}
          onToggleVisible={vi.fn()}
          engineActive={false}
          snapshot={null}
          samples={[unavailableSample]}
        />
      </I18nextProvider>,
    );
    expect(
      screen.getByText(/Los sensores térmicos del sistema no están disponibles/i),
    ).toBeInTheDocument();
  });

  it("SimpleModePanel and EnginePanel support selecting Ollama backend, local models, loopback port, and OLLAMA_* preview", async () => {
    await i18n.changeLanguage("en");
    const onEngineKindChange = vi.fn().mockResolvedValue(undefined);
    const onOllamaModelChange = vi.fn();
    const onOllamaPortChange = vi.fn();
    const onLaunch = vi.fn().mockResolvedValue(undefined);

    const ollamaInfo = {
      installed: true,
      binary_path: "C:\\Users\\test\\Ollama\\ollama.exe",
      version: "0.33.2",
      port: 11434,
      selected_model: "qwen2.5:3b",
      server_running: false,
      models: [
        {
          name: "qwen2.5:3b",
          size_bytes: 1_900_000_000,
          family: null,
          parameter_size: null,
          quantization_level: null,
          source: "local_manifest" as const,
        },
      ],
    };

    render(
      <I18nextProvider i18n={i18n}>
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
            args: ["ollama.exe", "serve"],
            command_line:
              "OLLAMA_HOST=127.0.0.1:11434 OLLAMA_CONTEXT_LENGTH=4096 ollama.exe serve",
            env_vars: [
              ["OLLAMA_HOST", "127.0.0.1:11434"],
              ["OLLAMA_CONTEXT_LENGTH", "4096"],
            ],
            omitted_flags: [],
          }}
          snapshot={null}
          logs={[]}
          busyAction={false}
          errorMsg={null}
          onLaunch={onLaunch}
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
          onEngineKindChange={onEngineKindChange}
          ollamaInfo={ollamaInfo}
          ollamaPort="11434"
          onOllamaPortChange={onOllamaPortChange}
          ollamaModel="qwen2.5:3b"
          onOllamaModelChange={onOllamaModelChange}
          onRefreshOllama={vi.fn().mockResolvedValue(undefined)}
          onBrowseOllamaBinary={vi.fn().mockResolvedValue(undefined)}
        />
      </I18nextProvider>,
    );

    const ollamaBtn = screen.getByRole("button", { name: "Ollama" });
    const llamaBtn = screen.getByRole("button", { name: "llama.cpp" });
    expect(ollamaBtn).toHaveAttribute("aria-pressed", "true");
    expect(llamaBtn).toHaveAttribute("aria-pressed", "false");
    fireEvent.click(llamaBtn);
    expect(onEngineKindChange).toHaveBeenCalledWith("llama_cpp");

    expect(screen.getByText(/Ollama v0\.33\.2 detected/i)).toBeInTheDocument();
    expect(screen.getByText(/OLLAMA_HOST=127\.0\.0\.1:11434/)).toBeInTheDocument();

    const portInput = screen.getByLabelText(/Loopback port/i);
    fireEvent.change(portInput, { target: { value: "11435" } });
    expect(onOllamaPortChange).toHaveBeenCalledWith("11435");

    const launchBtn = screen.getByRole("button", { name: "Launch" });
    expect(launchBtn).toBeEnabled();
    fireEvent.click(launchBtn);
    expect(onLaunch).toHaveBeenCalledTimes(1);
  });

  it("UX-01: hides Chat UI link when Ollama is running, shows Copy API URL and ollama run hint, and uses running engine over preference", async () => {
    await i18n.changeLanguage("es");
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });

    const baseSnapshot: EngineRuntimeSnapshot = {
      engine_kind: "ollama",
      status: {
        state: "running",
        pid: 4242,
        endpoint: "http://127.0.0.1:11435",
      },
      binary_path: "C:\\Ollama\\ollama.exe",
      active_model: "qwen2.5:3b",
      endpoint: "http://127.0.0.1:11435",
      pid: 4242,
      command_args: ["ollama.exe", "serve"],
      command_line: "OLLAMA_HOST=127.0.0.1:11435 ollama.exe serve",
      omitted_flags: [],
      restart_attempts: 0,
      max_restart_attempts: 0,
      auto_restart_enabled: false,
      idle_timeout_secs: null,
      idle_remaining_secs: null,
      last_note: null,
      log_file_path: "C:\\logs\\engine.log",
    };

    const renderSimple = (
      prefKind: "llama_cpp" | "ollama",
      snap: EngineRuntimeSnapshot,
    ) =>
      render(
        <I18nextProvider i18n={i18n}>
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
            snapshot={snap}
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
            engineKind={prefKind}
          />
        </I18nextProvider>,
      );

    // 1. Ollama running on custom port (11435) even with llama_cpp preference -> no Chat UI link, Copy API URL + OLLAMA_HOST hint
    const first = renderSimple("llama_cpp", baseSnapshot);
    expect(
      screen.queryByRole("link", { name: /Abrir interfaz de chat/i }),
    ).not.toBeInTheDocument();
    const copyApiBtn = screen.getByRole("button", {
      name: /Copiar URL de la API/i,
    });
    fireEvent.click(copyApiBtn);
    expect(writeText).toHaveBeenCalledWith("http://127.0.0.1:11435");
    expect(
      screen.getByText(/OLLAMA_HOST=127\.0\.0\.1:11435 ollama run qwen2\.5:3b/),
    ).toBeInTheDocument();
    first.unmount();

    // 2. Preference is Ollama, but llama.cpp is actually running -> Chat UI link MUST appear
    const llamaRunning: EngineRuntimeSnapshot = {
      ...baseSnapshot,
      engine_kind: "llama_cpp",
      active_model: "C:\\models\\demo.gguf",
      endpoint: "http://127.0.0.1:8080",
      status: {
        state: "running",
        pid: 1234,
        endpoint: "http://127.0.0.1:8080",
      },
    };
    const second = renderSimple("ollama", llamaRunning);
    expect(
      screen.getByRole("link", { name: /Abrir interfaz de chat/i }),
    ).toHaveAttribute("href", "http://127.0.0.1:8080");
    second.unmount();

    // 3. Invalid non-loopback endpoint -> neither chat link nor copy button
    const badEndpoint: EngineRuntimeSnapshot = {
      ...baseSnapshot,
      status: {
        state: "running",
        pid: 4242,
        endpoint: "http://0.0.0.0:11434",
      },
      endpoint: "http://0.0.0.0:11434",
    };
    const third = renderSimple("ollama", badEndpoint);
    expect(
      screen.queryByRole("link", { name: /Abrir interfaz de chat/i }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: /Copiar URL/i }),
    ).not.toBeInTheDocument();
    third.unmount();

    // 4. WebPanelView with Ollama running on default port 11434 -> no chat link, Copy API URL, plain `ollama run` without OLLAMA_HOST
    const webStatusOllama: WebStatusResponse = {
      engine_kind: "ollama",
      preferred_engine_kind: "ollama",
      status: {
        state: "running",
        pid: 7777,
        endpoint: "http://127.0.0.1:11434",
      },
      endpoint: "http://127.0.0.1:11434",
      pid: 7777,
      active_model_name: "qwen2.5:3b",
      active_model_id: null,
      active_profile_id: "p_0123456789abcdef01234567",
      restart_attempts: 0,
      max_restart_attempts: 0,
      auto_restart_enabled: false,
      idle_timeout_secs: null,
      idle_remaining_secs: null,
      last_note: null,
      last_note_code: null,
      safety_warnings: [],
      metrics_enabled: false,
      tuner_running: false,
    };
    const makeTransport = (st: WebStatusResponse): WebPanelTransport => ({
      getSession: vi.fn().mockResolvedValue({
        mode: "web",
        csrf_token: "a".repeat(64),
        app_info: {
          name: "SpeedIA",
          version: "0.2.0",
          platform: "windows",
          platform_supported: true,
        },
        active_profile_id: "p_0123456789abcdef01234567",
      }),
      getStatus: vi.fn().mockResolvedValue(st),
      getTelemetry: vi.fn().mockResolvedValue({
        panel_visible: true,
        web_clients: 1,
        engine_active: true,
        metrics_available: false,
        metrics_error: null,
        latest: null,
        history: [],
      }),
      getModels: vi.fn().mockResolvedValue({
        models: [],
        scanned_at_unix_ms: 1,
      }),
      getProfiles: vi.fn().mockResolvedValue({
        active_profile_id: "p_0123456789abcdef01234567",
        profiles: [],
      }),
      getLogs: vi.fn().mockResolvedValue({ lines: [], next_seq: 1 }),
      startEngine: vi.fn().mockResolvedValue(st),
      stopEngine: vi.fn().mockResolvedValue(st),
      subscribeEvents: vi.fn().mockReturnValue(() => undefined),
    });

    const fourth = render(
      <I18nextProvider i18n={i18n}>
        <WebPanelView
          transport={makeTransport(webStatusOllama)}
          session={{
            mode: "web",
            csrf_token: "a".repeat(64),
            app_info: {
              name: "SpeedIA",
              version: "0.2.0",
              platform: "windows",
              platform_supported: true,
            },
            active_profile_id: "p_0123456789abcdef01234567",
          }}
        />
      </I18nextProvider>,
    );
    await screen.findByRole("button", { name: /Copiar URL de la API/i });
    expect(
      screen.queryByRole("link", { name: /Abrir interfaz de chat/i }),
    ).not.toBeInTheDocument();
    const hintText = screen.getByText(/ollama run qwen2\.5:3b/);
    expect(hintText.textContent).not.toContain("OLLAMA_HOST=");
    fourth.unmount();
  });

  it("UX-05: WebPanelView disables Launch and shows notice when Ollama is preferred or running", async () => {
    await i18n.changeLanguage("es");
    const appInfo = {
      name: "SpeedIA",
      version: "0.2.0",
      platform: "windows",
      platform_supported: true,
    };
    const model = {
      id: "m_0123456789abcdef01234567",
      name: "Demo 3B",
      total_size_bytes: 2_000_000_000,
      architecture: "llama",
      quantization_label: "Q4_K_M",
      parameter_label: "3B",
      architecture_kind: "dense" as const,
      max_context_tokens: 8192,
      fit_max_context_tokens: 8192,
      multipart: { kind: "single" as const },
      fit_status: "fits" as const,
      fits: true,
      performance: {
        kind: "unavailable" as const,
        reason: "no_hardware_bandwidth" as const,
      },
    };
    const profile = {
      id: "p_0123456789abcdef01234567",
      name: "Fast",
      goal: "fast" as const,
      builtin: true,
      description: null,
      bench_tg_tps: null,
      bench_pp_tps: null,
      is_estimated: false,
      speed_source: "none" as const,
      ctx_size: 4096,
      threads: 6,
      gpu_layers: 0,
      cache_type_k: null,
    };
    const makeTransport = (st: WebStatusResponse): WebPanelTransport => ({
      getSession: vi.fn().mockResolvedValue({
        mode: "web",
        csrf_token: "b".repeat(64),
        app_info: appInfo,
        active_profile_id: profile.id,
      }),
      getStatus: vi.fn().mockResolvedValue(st),
      getTelemetry: vi.fn().mockResolvedValue({
        panel_visible: true,
        web_clients: 1,
        engine_active: false,
        metrics_available: false,
        metrics_error: null,
        latest: null,
        history: [],
      }),
      getModels: vi.fn().mockResolvedValue({
        models: [model],
        scanned_at_unix_ms: 1,
      }),
      getProfiles: vi.fn().mockResolvedValue({
        active_profile_id: profile.id,
        profiles: [profile],
      }),
      getLogs: vi.fn().mockResolvedValue({ lines: [], next_seq: 1 }),
      startEngine: vi.fn().mockResolvedValue(st),
      stopEngine: vi.fn().mockResolvedValue(st),
      subscribeEvents: vi.fn().mockReturnValue(() => undefined),
    });

    const preferredStatus: WebStatusResponse = {
      engine_kind: "llama_cpp",
      preferred_engine_kind: "ollama",
      status: { state: "stopped" },
      endpoint: null,
      pid: null,
      active_model_name: null,
      active_model_id: null,
      active_profile_id: profile.id,
      restart_attempts: 0,
      max_restart_attempts: 0,
      auto_restart_enabled: false,
      idle_timeout_secs: null,
      idle_remaining_secs: null,
      last_note: null,
      last_note_code: null,
      safety_warnings: [],
      metrics_enabled: false,
      tuner_running: false,
    };
    const first = render(
      <I18nextProvider i18n={i18n}>
        <WebPanelView
          transport={makeTransport(preferredStatus)}
          session={{
            mode: "web",
            csrf_token: "b".repeat(64),
            app_info: appInfo,
            active_profile_id: profile.id,
          }}
        />
      </I18nextProvider>,
    );
    await screen.findByText(/El panel web local solo inicia y detiene llama\.cpp/i);
    expect(screen.getByRole("button", { name: "Lanzar" })).toBeDisabled();
    expect(
      screen.getByRole("button", { name: "Detener servidor" }),
    ).toBeDisabled();
    first.unmount();

    const runningOllamaStatus: WebStatusResponse = {
      ...preferredStatus,
      engine_kind: "ollama",
      preferred_engine_kind: "llama_cpp",
      status: {
        state: "running",
        pid: 9999,
        endpoint: "http://127.0.0.1:11434",
      },
      endpoint: "http://127.0.0.1:11434",
      pid: 9999,
    };
    const second = render(
      <I18nextProvider i18n={i18n}>
        <WebPanelView
          transport={makeTransport(runningOllamaStatus)}
          session={{
            mode: "web",
            csrf_token: "b".repeat(64),
            app_info: appInfo,
            active_profile_id: profile.id,
          }}
        />
      </I18nextProvider>,
    );
    await screen.findByText(/Ollama está en marcha actualmente/i);
    expect(screen.getByRole("button", { name: "Lanzar" })).toBeDisabled();
    expect(
      screen.getByRole("button", { name: "Detener servidor" }),
    ).toBeDisabled();
    second.unmount();
  });

  it("UX-04: Ollama profile cards hide -t/-ngl, label size estimates honestly, and empty states show deterministic guidance", async () => {
    await i18n.changeLanguage("es");
    const guidanceDedicated = {
      status: "recommended" as const,
      reason: null,
      recommended_min_bytes: 1_500_000_000,
      recommended_max_bytes: 4_500_000_000,
      tight_max_bytes: 6_000_000_000,
      max_with_ram_offload_bytes: 36_000_000_000,
      ram_budget_bytes: 43_000_000_000,
      vram_budget_bytes: 7_200_000_000,
      reference_kv_bytes: 536_870_912,
      reference_context_tokens: 4096,
      has_dedicated_gpu: true,
      integrated_gpu_shared_memory: false,
    };

    const ollamaInfo = {
      installed: true,
      binary_path: "C:\\Ollama\\ollama.exe",
      version: "0.33.2",
      port: 11434,
      selected_model: "model-a:tag",
      server_running: false,
      models: [
        {
          name: "model-a:tag",
          size_bytes: 2_000_000_000,
          family: null,
          parameter_size: null,
          quantization_level: null,
          source: "local_manifest" as const,
          size_fit_estimate: "fits" as const,
        },
        {
          name: "model-unknown:tag",
          size_bytes: null,
          family: null,
          parameter_size: null,
          quantization_level: null,
          source: "local_manifest" as const,
          size_fit_estimate: "unknown" as const,
        },
      ],
    };

    const view1 = render(
      <I18nextProvider i18n={i18n}>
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
          engineKind="ollama"
          ollamaInfo={ollamaInfo}
          ollamaModel="model-a:tag"
          sizeRecommendation={guidanceDedicated}
        />
      </I18nextProvider>,
    );

    // Ollama cards show Context/KV/FA only — never -t or -ngl.
    expect(screen.queryByText(/-t 8/)).not.toBeInTheDocument();
    expect(screen.queryByText(/-ngl 32/)).not.toBeInTheDocument();
    expect(screen.getAllByText(/Contexto:/i).length).toBeGreaterThan(0);
    expect(screen.getAllByText(/FA:/i).length).toBeGreaterThan(0);
    expect(screen.getAllByText(/Estimación por tamaño: Cabe/i).length).toBeGreaterThan(0);
    view1.unmount();

    // Unknown size model must say "No se puede saber" and NEVER "Cabe".
    const view2 = render(
      <I18nextProvider i18n={i18n}>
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
          engineKind="ollama"
          ollamaInfo={{ ...ollamaInfo, models: [ollamaInfo.models[1]] }}
          ollamaModel="model-unknown:tag"
          sizeRecommendation={guidanceDedicated}
        />
      </I18nextProvider>,
    );
    expect(screen.getAllByText(/No se puede saber/i).length).toBeGreaterThan(0);
    expect(screen.queryByText(/Estimación por tamaño: Cabe/i)).not.toBeInTheDocument();
    view2.unmount();

    // Empty ModelExplorerPanel renders D37 guidance with range, quantization note, disclaimer, no links, no tok/s.
    const view3 = render(
      <I18nextProvider i18n={i18n}>
        <ModelExplorerPanel
          scanResult={{
            folders: [],
            models: [],
            folder_errors: [],
            warnings: [],
            scanned_at_unix_ms: 1,
            scanned_files: 0,
            timed_out: false,
            truncated_file_limit: false,
            cancelled: false,
          }}
          scanning={false}
          errorMsg={null}
          selectedModelPath=""
          busyAction={false}
          tunerRunning={false}
          sizeRecommendation={guidanceDedicated}
          onAddFolder={vi.fn().mockResolvedValue(undefined)}
          onRemoveFolder={vi.fn().mockResolvedValue(undefined)}
          onRescan={vi.fn().mockResolvedValue(undefined)}
          onSelectModel={vi.fn()}
          onOptimizeModel={vi.fn().mockResolvedValue(undefined)}
          onLaunchModel={vi.fn().mockResolvedValue(undefined)}
        />
      </I18nextProvider>,
    );
    const region = screen.getByRole("region", {
      name: /Tamaño de modelo recomendado/i,
    });
    expect(region.textContent).toMatch(/cuantización/i);
    expect(region.textContent).toMatch(/programas que tengas abiertos/i);
    expect(region.textContent).toMatch(/no se estima la velocidad/i);
    expect(region.textContent).not.toMatch(/tok\/s/i);
    expect(region.querySelector("a")).toBeNull();
    view3.unmount();
  });

  it("H6-03: disables Restart button in SimpleModePanel and AdvancedParamsPanel when last engine mismatches selected engine", async () => {
    await i18n.changeLanguage("en");
    const llamaSnap: EngineRuntimeSnapshot = {
      engine_kind: "llama_cpp",
      status: { state: "stopped" },
      binary_path: "C:\\engines\\llama-server.exe",
      active_model: "C:\\models\\demo.gguf",
      endpoint: null,
      pid: null,
      command_args: [],
      command_line: null,
      omitted_flags: [],
      restart_attempts: 0,
      max_restart_attempts: 2,
      auto_restart_enabled: false,
      idle_timeout_secs: null,
      idle_remaining_secs: null,
      last_note: null,
      log_file_path: "C:\\logs\\engine.log",
    };

    const simpleView = render(
      <I18nextProvider i18n={i18n}>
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
          snapshot={llamaSnap}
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
        />
      </I18nextProvider>,
    );
    expect(screen.getByRole("button", { name: /^Restart$/i })).toBeDisabled();
    simpleView.unmount();

    const advView = render(
      <I18nextProvider i18n={i18n}>
        <AdvancedParamsPanel
          lang="en"
          catalog={SAMPLE_CATALOG}
          profilesResponse={SAMPLE_PROFILES}
          activeProfileId="builtin:fast"
          draftConfig={SAMPLE_CONFIG}
          supportedFlags={null}
          preview={null}
          snapshot={llamaSnap}
          busyAction={false}
          hasAcceptedEngine={true}
          modelPath=""
          engineKind="ollama"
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
      </I18nextProvider>,
    );
    expect(screen.getByRole("button", { name: /^Restart$/i })).toBeDisabled();
    advView.unmount();
  });

  it("H4-10: WebPanelView deduplicates SSE logs, refreshes profiles on change, and shows SSE disconnected notice", async () => {
    await i18n.changeLanguage("en");
    const appInfo = {
      name: "SpeedIA",
      version: "0.2.0",
      platform: "windows",
      platform_supported: true,
    };
    const initialProfile = {
      id: "p_000000000000000000000001",
      name: "Fast",
      goal: "fast" as const,
      builtin: true,
      description: null,
      bench_tg_tps: null,
      bench_pp_tps: null,
      is_estimated: false,
      speed_source: "none" as const,
      ctx_size: 4096,
      threads: 8,
      gpu_layers: 32,
      cache_type_k: null,
    };
    const updatedProfile = {
      id: "p_000000000000000000000002",
      name: "My Custom",
      goal: "fast" as const,
      builtin: false,
      description: null,
      bench_tg_tps: null,
      bench_pp_tps: null,
      is_estimated: false,
      speed_source: "none" as const,
      ctx_size: 8192,
      threads: 8,
      gpu_layers: 32,
      cache_type_k: null,
    };
    const statusRes: WebStatusResponse = {
      engine_kind: "llama_cpp",
      preferred_engine_kind: "llama_cpp",
      status: { state: "stopped" },
      endpoint: null,
      pid: null,
      active_model_name: null,
      active_model_id: null,
      active_profile_id: initialProfile.id,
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
    };

    let capturedHandlers: Parameters<WebPanelTransport["subscribeEvents"]>[0] =
      {};
    let getProfilesCalls = 0;
    const transport: WebPanelTransport = {
      getSession: vi.fn().mockResolvedValue({
        mode: "web",
        csrf_token: "c".repeat(64),
        app_info: appInfo,
        active_profile_id: initialProfile.id,
      }),
      getStatus: vi.fn().mockResolvedValue(statusRes),
      getTelemetry: vi.fn().mockResolvedValue({
        panel_visible: true,
        web_clients: 1,
        engine_active: false,
        metrics_available: false,
        metrics_error: null,
        latest: null,
        history: [],
      }),
      getModels: vi.fn().mockResolvedValue({
        models: [
          {
            id: "m_000000000000000000000001",
            name: "demo.gguf",
            total_size_bytes: 1_000_000_000,
            architecture: "llama",
            quantization_label: "Q4_K_M",
            parameter_label: "3B",
            architecture_kind: "dense",
            max_context_tokens: 4096,
            fit_max_context_tokens: 4096,
            multipart: "single",
            fit_status: "fits",
            fits: true,
            performance: { kind: "unavailable", reason: "no_data" },
          },
        ],
        scanned_at_unix_ms: 1,
      }),
      getProfiles: vi.fn().mockImplementation(async () => {
        getProfilesCalls += 1;
        return {
          active_profile_id:
            getProfilesCalls === 1 ? initialProfile.id : updatedProfile.id,
          profiles:
            getProfilesCalls === 1
              ? [initialProfile]
              : [initialProfile, updatedProfile],
        };
      }),
      getLogs: vi.fn().mockResolvedValue({
        lines: [
          {
            seq: 42,
            timestamp_unix_ms: 1,
            stream: "stdout",
            line: "unique-log-entry-42",
          },
        ],
        next_seq: 43,
      }),
      startEngine: vi.fn().mockResolvedValue(statusRes),
      stopEngine: vi.fn().mockResolvedValue(statusRes),
      subscribeEvents: (handlers) => {
        capturedHandlers = handlers;
        return () => {};
      },
    };

    const view = render(
      <I18nextProvider i18n={i18n}>
        <WebPanelView
          transport={transport}
          session={{
            mode: "web",
            csrf_token: "c".repeat(64),
            app_info: appInfo,
            active_profile_id: initialProfile.id,
          }}
        />
      </I18nextProvider>,
    );

    await screen.findByText(/unique-log-entry-42/i);

    // Duplicate SSE log with same seq must not render twice.
    act(() => {
      capturedHandlers.onLog?.({
        seq: 42,
        timestamp_unix_ms: 1,
        stream: "stdout",
        line: "unique-log-entry-42",
      });
    });
    expect(screen.getAllByText(/unique-log-entry-42/i)).toHaveLength(1);

    // Profile changed event must refresh getProfiles().
    act(() => {
      capturedHandlers.onProfileChanged?.({
        active_profile_id: updatedProfile.id,
        restarted: false,
      });
    });
    await screen.findByRole("option", { name: /My Custom/i });
    expect(getProfilesCalls).toBeGreaterThanOrEqual(2);

    // SSE error with valid session must show disconnected notice.
    act(() => {
      capturedHandlers.onError?.();
    });
    await screen.findByText(/Live updates.*disconnected|stream.*unavailable/i);

    // Receiving a subsequent SSE status clears the disconnected notice.
    act(() => {
      capturedHandlers.onStatus?.(statusRes);
    });
    await waitFor(() => {
      expect(
        screen.queryByText(/Live updates.*disconnected|stream.*unavailable/i),
      ).not.toBeInTheDocument();
    });

    view.unmount();
  });

  it("H6-07: WebPanelView profile options explicitly label Measured, Estimated, and Partial speeds", async () => {
    await i18n.changeLanguage("es");
    const appInfo = {
      name: "SpeedIA",
      version: "0.2.0",
      platform: "windows",
      platform_supported: true,
    };
    const statusRes: WebStatusResponse = {
      engine_kind: "llama_cpp",
      preferred_engine_kind: "llama_cpp",
      status: { state: "stopped" },
      endpoint: null,
      pid: null,
      active_model_name: null,
      active_model_id: null,
      active_profile_id: "p_000000000000000000000001",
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
    };
    const transport: WebPanelTransport = {
      getSession: vi.fn().mockResolvedValue({
        mode: "web",
        csrf_token: "d".repeat(64),
        app_info: appInfo,
        active_profile_id: "p_000000000000000000000001",
      }),
      getStatus: vi.fn().mockResolvedValue(statusRes),
      getTelemetry: vi.fn().mockResolvedValue({
        panel_visible: true,
        web_clients: 1,
        engine_active: false,
        metrics_available: false,
        metrics_error: null,
        latest: null,
        history: [],
      }),
      getModels: vi.fn().mockResolvedValue({
        models: [
          {
            id: "m_000000000000000000000001",
            name: "demo.gguf",
            total_size_bytes: 1_000_000_000,
            architecture: "llama",
            quantization_label: "Q4_K_M",
            parameter_label: "3B",
            architecture_kind: "dense",
            max_context_tokens: 4096,
            fit_max_context_tokens: 4096,
            multipart: "single",
            fit_status: "fits",
            fits: true,
            performance: { kind: "unavailable", reason: "no_data" },
          },
        ],
        scanned_at_unix_ms: 1,
      }),
      getProfiles: vi.fn().mockResolvedValue({
        active_profile_id: "p_000000000000000000000001",
        partial_cache: { steps_done: 3, steps_total: 6 },
        profiles: [
          {
            id: "p_000000000000000000000001",
            name: "Fast Measured",
            goal: "fast",
            builtin: false,
            description: null,
            bench_tg_tps: 42.5,
            bench_pp_tps: 300.0,
            is_estimated: false,
            speed_source: "measured",
            ctx_size: 4096,
            threads: 8,
            gpu_layers: 32,
            cache_type_k: null,
          },
          {
            id: "p_000000000000000000000002",
            name: "Balanced Est",
            goal: "balanced",
            builtin: false,
            description: null,
            bench_tg_tps: 24.5,
            bench_pp_tps: 180.0,
            is_estimated: true,
            speed_source: "estimated",
            ctx_size: 4096,
            threads: 8,
            gpu_layers: 32,
            cache_type_k: null,
          },
          {
            id: "p_000000000000000000000003",
            name: "Partial Run",
            goal: "long_context",
            builtin: true,
            description: null,
            bench_tg_tps: 31.0,
            bench_pp_tps: 200.0,
            is_estimated: false,
            speed_source: "partial",
            ctx_size: 8192,
            threads: 8,
            gpu_layers: 32,
            cache_type_k: null,
          },
        ],
      }),
      getLogs: vi.fn().mockResolvedValue({ lines: [], next_seq: 1 }),
      startEngine: vi.fn().mockResolvedValue(statusRes),
      stopEngine: vi.fn().mockResolvedValue(statusRes),
      subscribeEvents: () => () => {},
    };

    const view = render(
      <I18nextProvider i18n={i18n}>
        <WebPanelView
          transport={transport}
          session={{
            mode: "web",
            csrf_token: "d".repeat(64),
            app_info: appInfo,
            active_profile_id: "p_000000000000000000000001",
          }}
        />
      </I18nextProvider>,
    );

    await screen.findByRole("option", { name: /Fast Measured.*42\.5 tok\/s.*Medido/i });
    expect(
      screen.getByRole("option", { name: /Balanced Est.*~24\.5 tok\/s.*Estimado/i }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("option", { name: /Contexto largo.*31\.0 tok\/s.*Parcial 3\/6/i }),
    ).toBeInTheDocument();

    view.unmount();
  });

  it("H5-07: SystemSafetyPanel surfaces unprivileged priority note on Linux/macOS", async () => {
    await i18n.changeLanguage("es");
    const safety: SystemSafetySnapshot = {
      platform_name: "linux",
      platform_supported: true,
      supports_tray: true,
      can_elevate_process_priority: false,
      active_power_plan: { id: "balanced", name: "Balanced" },
      available_power_plans: [{ id: "balanced", name: "Balanced" }],
      high_performance_plan_id: null,
      switch_power_plan: true,
      switch_power_plan_on_battery: false,
      process_priority: "normal",
      dry_run: false,
      journal_path: "/home/user/.config/speedia/restore.json",
      pending_journal_entries: [],
      journal_error: null,
      last_applied: null,
      last_recovery: null,
      recovery_dismissed: false,
      dry_run_log: [],
      runtime_warnings: [],
    };
    const view = render(
      <I18nextProvider i18n={i18n}>
        <SystemSafetyPanel
          safety={safety}
          engineActive={false}
          onSafetyChange={vi.fn()}
          onRefresh={vi.fn().mockResolvedValue(undefined)}
          onUpdateSettings={vi.fn().mockResolvedValue(safety)}
          onClearDryRunLog={vi.fn().mockResolvedValue(safety)}
        />
      </I18nextProvider>,
    );
    expect(
      screen.getByText(/En Linux y macOS, subir la prioridad por encima de Normal requiere permisos/i),
    ).toBeInTheDocument();
    view.unmount();
  });

  it("H5-12: TelemetryPanel and AdvancedParamsPanel do not blame llama.cpp in Ollama mode", async () => {
    await i18n.changeLanguage("es");
    const ollamaSample: TelemetrySample = {
      timestamp_unix_ms: 1700000000000,
      engine_status: { state: "running", pid: 42, endpoint: "http://127.0.0.1:11434" },
      engine_pid: 42,
      system_cpu_percent: { status: "known", value: 12 },
      system_ram_used_bytes: { status: "known", value: 4_000_000_000 },
      system_ram_total_bytes: { status: "known", value: 16_000_000_000 },
      engine_cpu_percent: 4,
      engine_ram_bytes: 2_000_000_000,
      tokens_per_sec: {
        status: "unknown",
        reason: "Ollama does not expose a live tokens/s /metrics endpoint.",
      },
      prompt_tokens_per_sec: {
        status: "unknown",
        reason: "Ollama does not expose a live tokens/s /metrics endpoint.",
      },
      tokens_unavailable_code: "metrics_not_exposed_by_ollama",
      requests_processing: null,
      hardware: {
        gpu_name: null,
        gpu_utilization_percent: { status: "unknown", reason: "n/a" },
        gpu_vram_used_bytes: { status: "unknown", reason: "n/a" },
        gpu_vram_total_bytes: { status: "unknown", reason: "n/a" },
        gpu_temperature_celsius: { status: "unknown", reason: "n/a" },
        system_temperature_celsius: { status: "unknown", reason: "n/a" },
        gpu_source: null,
        temperature_source: null,
      },
    };
    const telView = render(
      <I18nextProvider i18n={i18n}>
        <TelemetryPanel
          visible
          engineActive
          samples={[ollamaSample]}
          snapshot={{
            sampling_active: true,
            panel_visible: true,
            engine_active: true,
            sample_count: 1,
            history: [ollamaSample],
            latest: ollamaSample,
          }}
          onToggleVisible={vi.fn()}
        />
      </I18nextProvider>,
    );
    expect(
      screen.getByText(/Ollama no expone un endpoint \/metrics/i),
    ).toBeInTheDocument();
    expect(telView.container.textContent?.toLowerCase()).not.toContain("llama.cpp");
    telView.unmount();

    const advView = render(
      <I18nextProvider i18n={i18n}>
        <AdvancedParamsPanel
          lang="es"
          catalog={{
            schema: "speedia.param_catalog.v1",
            parameters: [
              {
                id: "mlock",
                flag: "--mlock",
                aliases: ["--mlock"],
                param_type: "boolean",
                nullable: false,
                range: null,
                options: [],
                default: false,
                risk: "advanced",
                category: "memory",
                benchmarked: true,
                visible_in_advanced: true,
                label: { en: "Lock memory", es: "Bloquear memoria" },
                description: { en: "Locks weights", es: "Bloquea pesos" },
              },
            ],
          }}
          profilesResponse={null}
          activeProfileId="builtin:fast"
          draftConfig={{
            schema: "speedia.engine_config.v1",
            model_path: "qwen2.5:3b",
            host: "127.0.0.1",
            port: 11434,
            threads: 4,
            gpu_layers: null,
            ctx_size: 4096,
            batch_size: null,
            ubatch_size: null,
            flash_attn: "auto",
            cache_type_k: null,
            cache_type_v: null,
            no_mmap: false,
            mlock: false,
            cpu_moe: false,
            n_cpu_moe: null,
            override_tensors: [],
          }}
          supportedFlags={{ flags: ["--host", "--port"], flash_attn_style: "value_flag" }}
          preview={null}
          snapshot={null}
          busyAction={false}
          hasAcceptedEngine
          modelPath="qwen2.5:3b"
          engineKind="ollama"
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
      </I18nextProvider>,
    );
    expect(
      screen.getByText(/Ollama no expone este parámetro directamente/i),
    ).toBeInTheDocument();
    expect(advView.container.textContent?.toLowerCase()).not.toContain(
      "la compilación actual de llama.cpp",
    );
    advView.unmount();
  });

  it("H6-08: localizes and sanitizes raw backend errors and flags missing companion SHA-256", async () => {
    await i18n.changeLanguage("es");

    const tunerView = render(
      <I18nextProvider i18n={i18n}>
        <TunerPanel
          modelPath="models/demo.gguf"
          hasAcceptedEngine
          goal="fast"
          snapshot={{
            state: "failed",
            model_path: "models/demo.gguf",
            goal: "fast",
            progress: null,
            report: null,
            error: "permission denied\u202e secret",
            cached_report_available: false,
            checkpoint: null,
          }}
          onStartOptimize={vi.fn().mockResolvedValue(undefined)}
          onCancelOptimize={vi.fn().mockResolvedValue(undefined)}
          onDiscardCheckpoint={vi.fn().mockResolvedValue(undefined)}
          onClearCache={vi.fn().mockResolvedValue(undefined)}
          onSelectProfile={vi.fn().mockResolvedValue(undefined)}
        />
      </I18nextProvider>,
    );
    expect(tunerView.getByRole("alert").textContent).toContain("Permiso denegado");
    expect(tunerView.getByRole("alert").textContent).not.toContain("\u202e");
    tunerView.unmount();

    const explorerView = render(
      <I18nextProvider i18n={i18n}>
        <ModelExplorerPanel
          scanResult={null}
          scanning={false}
          errorMsg="permission denied\u202e folder"
          selectedModelPath=""
          busyAction={false}
          tunerRunning={false}
          onAddFolder={vi.fn().mockResolvedValue(undefined)}
          onRemoveFolder={vi.fn().mockResolvedValue(undefined)}
          onRescan={vi.fn().mockResolvedValue(undefined)}
          onSelectModel={vi.fn()}
          onOptimizeModel={vi.fn().mockResolvedValue(undefined)}
          onLaunchModel={vi.fn().mockResolvedValue(undefined)}
        />
      </I18nextProvider>,
    );
    expect(explorerView.getByRole("alert").textContent).toContain("Permiso denegado");
    expect(explorerView.getByRole("alert").textContent).not.toContain("\u202e");
    explorerView.unmount();

    const engineView = render(
      <I18nextProvider i18n={i18n}>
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
          onCheckReleases={vi.fn().mockResolvedValue({
            tag: "b13091\u202e",
            published_at: "2026-01-01T00:00:00Z",
            assets: [
              {
                asset_name: "llama-b13091-bin-win-cuda-x64.zip",
                backend_detail: "cuda",
                backend: "cuda",
                size_bytes: 1000,
                sha256: "a".repeat(64),
                companion_asset: {
                  asset_name: "cudart-llama-b13091.zip\u202e",
                  size_bytes: 500,
                  sha256: null,
                },
              },
            ],
          })}
          onDownloadRelease={vi.fn().mockResolvedValue(null)}
          idleMinutes="0"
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
        />
      </I18nextProvider>,
    );
    fireEvent.click(
      engineView.getByRole("button", { name: /Buscar releases/i }),
    );
    await waitFor(() => {
      expect(
        engineView.getByText(/Último release compatible: b13091/i),
      ).toBeInTheDocument();
    });
    expect(engineView.container.textContent).not.toContain("\u202e");
    expect(
      engineView.getByText(/no publica suma SHA-256 y no se puede descargar/i),
    ).toBeInTheDocument();
    engineView.unmount();
  });

  it("FirstRunWizard stays on step 2 when parent re-renders with a new onSkip callback", async () => {
    await i18n.changeLanguage("en");
    const makeProps = (onSkip: () => Promise<void>) => ({
      open: true,
      hardware: SAMPLE_HW,
      hardwareLoading: false,
      onRefreshHardware: vi.fn().mockResolvedValue(undefined),
      selectedEngine: null,
      onCheckReleases: vi.fn().mockResolvedValue(null),
      onDownloadRelease: vi.fn().mockResolvedValue(null),
      onAcceptEngine: vi.fn().mockResolvedValue(undefined),
      onBrowseEngineBinary: vi.fn().mockResolvedValue(undefined),
      modelScan: null,
      modelsScanning: false,
      onAddModelFolder: vi.fn().mockResolvedValue(undefined),
      onComplete: vi.fn().mockResolvedValue(undefined),
      onSkip,
    });

    const { rerender } = render(
      <I18nextProvider i18n={i18n}>
        <FirstRunWizard {...makeProps(vi.fn().mockResolvedValue(undefined))} />
      </I18nextProvider>,
    );

    fireEvent.click(screen.getByRole("button", { name: /^Next$/i }));
    expect(screen.getByText(/Step 2 of 3/i)).toBeInTheDocument();

    rerender(
      <I18nextProvider i18n={i18n}>
        <FirstRunWizard {...makeProps(vi.fn().mockResolvedValue(undefined))} />
      </I18nextProvider>,
    );
    expect(screen.getByText(/Step 2 of 3/i)).toBeInTheDocument();
  });

  it("ErrorBoundary renders localized alert fallback when a child throws", async () => {
    await i18n.changeLanguage("en");
    const consoleSpy = vi.spyOn(console, "error").mockImplementation(() => {});
    const Boom = () => {
      throw new Error("Simulated render crash");
    };
    try {
      render(
        <I18nextProvider i18n={i18n}>
          <ErrorBoundary>
            <Boom />
          </ErrorBoundary>
        </I18nextProvider>,
      );
      expect(screen.getByRole("alert")).toBeInTheDocument();
      expect(screen.getByText(/Something went wrong/i)).toBeInTheDocument();
      expect(screen.getByText(/Simulated render crash/i)).toBeInTheDocument();
      expect(
        screen.getByRole("button", { name: /Reload interface/i }),
      ).toBeInTheDocument();
    } finally {
      consoleSpy.mockRestore();
    }
  });

  it("WebPanelView shows disconnect notice when SSE errors and getSession fails with network error", async () => {
    await i18n.changeLanguage("en");
    let capturedOnError: (() => void) | undefined;
    const status: WebStatusResponse = {
      engine_kind: "llama_cpp",
      preferred_engine_kind: "llama_cpp",
      status: { state: "stopped" },
      endpoint: null,
      pid: null,
      active_model_name: null,
      active_model_id: null,
      active_profile_id: "builtin:fast",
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
    };
    const transport: WebPanelTransport = {
      getSession: vi.fn().mockRejectedValue(new TypeError("Failed to fetch")),
      getStatus: vi.fn().mockResolvedValue(status),
      getTelemetry: vi.fn().mockResolvedValue({
        sampling_active: false,
        panel_visible: false,
        engine_active: false,
        sample_count: 0,
        history: [],
        latest: null,
      }),
      getModels: vi.fn().mockResolvedValue({
        models: [],
        scanned_at_unix_ms: 0,
      }),
      getProfiles: vi.fn().mockResolvedValue({
        active_profile_id: "builtin:fast",
        profiles: [],
      }),
      getLogs: vi.fn().mockResolvedValue({ lines: [], next_seq: 1 }),
      startEngine: vi.fn().mockResolvedValue(status),
      stopEngine: vi.fn().mockResolvedValue(status),
      subscribeEvents: (handlers) => {
        capturedOnError = handlers.onError;
        return () => {};
      },
    };

    render(
      <I18nextProvider i18n={i18n}>
        <WebPanelView
          transport={transport}
          session={{
            mode: "web",
            csrf_token: "csrf-test",
            app_info: {
              name: "SpeedIA",
              version: "0.2.0",
              platform: "windows",
              platform_supported: true,
            },
            active_profile_id: "builtin:fast",
          }}
        />
      </I18nextProvider>,
    );

    await waitFor(() => expect(capturedOnError).toBeDefined());
    act(() => {
      capturedOnError?.();
    });

    await waitFor(() => {
      expect(
        screen.getByText(/Live updates stream is disconnected/i),
      ).toBeInTheDocument();
    });
  });

  it("HeaderMenu toggles mode, language, theme, and dismisses on Escape and outside click", async () => {
    await i18n.changeLanguage("en");
    delete document.documentElement.dataset.theme;
    window.localStorage.removeItem("speedia-theme");

    const onLanguageChange = vi.fn();
    const onModeChange = vi.fn();

    render(
      <I18nextProvider i18n={i18n}>
        <div>
          <button type="button">Outside target</button>
          <HeaderMenu
            currentLang="en"
            onLanguageChange={onLanguageChange}
            mode="simple"
            onModeChange={onModeChange}
          />
        </div>
      </I18nextProvider>,
    );

    const trigger = screen.getByRole("button", { name: /Open options menu/i });
    expect(trigger).toHaveAttribute("aria-expanded", "false");

    fireEvent.click(trigger);
    expect(trigger).toHaveAttribute("aria-expanded", "true");

    // Language toggle
    fireEvent.click(screen.getByRole("button", { name: /Español/i }));
    expect(onLanguageChange).toHaveBeenCalledWith("es");

    // Theme toggle persists dataset + localStorage
    const themeBtn = screen.getByRole("button", {
      name: /Toggle light or dark theme/i,
    });
    fireEvent.click(themeBtn);
    expect(document.documentElement.dataset.theme).toBe("dark");
    expect(window.localStorage.getItem("speedia-theme")).toBe("dark");

    // Escape closes and restores focus to trigger
    fireEvent.keyDown(window, { key: "Escape" });
    expect(trigger).toHaveAttribute("aria-expanded", "false");
    expect(document.activeElement).toBe(trigger);

    // Reopen and click mode -> closes and invokes onModeChange
    fireEvent.click(trigger);
    fireEvent.click(screen.getByRole("button", { name: /^Advanced$/i }));
    expect(onModeChange).toHaveBeenCalledWith("advanced");
    expect(trigger).toHaveAttribute("aria-expanded", "false");

    // Reopen and click outside pointerdown -> closes menu
    fireEvent.click(trigger);
    expect(trigger).toHaveAttribute("aria-expanded", "true");
    fireEvent.pointerDown(screen.getByRole("button", { name: /Outside target/i }));
    expect(trigger).toHaveAttribute("aria-expanded", "false");
  });

  it("AdvancedModeDialog renders alertdialog semantics and handles Cancel, Confirm, and Escape", async () => {
    await i18n.changeLanguage("en");
    const onCancel = vi.fn();
    const onConfirm = vi.fn();

    render(
      <I18nextProvider i18n={i18n}>
        <AdvancedModeDialog
          open={true}
          onCancel={onCancel}
          onConfirm={onConfirm}
        />
      </I18nextProvider>,
    );

    const dialog = screen.getByRole("alertdialog");
    expect(dialog).toHaveAttribute("aria-modal", "true");
    expect(dialog).toHaveAttribute("aria-labelledby", "adv-warning-title");

    fireEvent.click(screen.getByRole("button", { name: /Stay in Simple/i }));
    expect(onCancel).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByRole("button", { name: /Enter Advanced Mode/i }));
    expect(onConfirm).toHaveBeenCalledTimes(1);

    fireEvent.keyDown(window, { key: "Escape" });
    expect(onCancel).toHaveBeenCalledTimes(2);
  });

  it("renders local SpeedIA Router bridge conditionally in Simple Mode and permanently in Advanced Mode", async () => {
    await i18n.changeLanguage("es");
    const onToggleRouterBridge = vi.fn().mockResolvedValue(undefined);
    const acceptedEngine = {
      id: "managed:1",
      label: "llama.cpp b13091",
      source: "managed_download" as const,
      binary_path: "C:\\engines\\llama-server.exe",
      tag: "b13091",
      backend: "vulkan",
      accepted: true,
    };

    const baseSimpleProps = {
      modelPath: "C:\\models\\demo.gguf",
      onModelPathChange: vi.fn(),
      onBrowseModel: vi.fn().mockResolvedValue(undefined),
      onAnalyzeModel: vi.fn().mockResolvedValue(undefined),
      plannerLoading: false,
      plannerError: null,
      plannerResult: null,
      selectedEngine: acceptedEngine,
      onAcceptEngine: vi.fn().mockResolvedValue(undefined),
      onBrowseEngineBinary: vi.fn().mockResolvedValue(undefined),
      onCheckReleases: vi.fn().mockResolvedValue(null),
      onDownloadRelease: vi.fn().mockResolvedValue(null),
      profilesResponse: SAMPLE_PROFILES,
      activeProfileId: "builtin:fast",
      onSelectProfile: vi.fn().mockResolvedValue(undefined),
      preview: null,
      snapshot: null,
      logs: [],
      busyAction: false,
      errorMsg: null,
      onLaunch: vi.fn().mockResolvedValue(undefined),
      onStop: vi.fn().mockResolvedValue(undefined),
      onRestart: vi.fn().mockResolvedValue(undefined),
      onClearLogs: vi.fn().mockResolvedValue(undefined),
      onSwitchToAdvanced: vi.fn(),
      tunerSnapshot: null,
      onStartOptimize: vi.fn().mockResolvedValue(undefined),
      onCancelOptimize: vi.fn().mockResolvedValue(undefined),
      onDiscardCheckpoint: vi.fn().mockResolvedValue(undefined),
      onClearBenchCache: vi.fn().mockResolvedValue(undefined),
      onToggleRouterBridge,
    };

    // 1. Simple Mode hides the bridge when neither detected nor enabled.
    const { rerender } = render(
      <I18nextProvider i18n={i18n}>
        <SimpleModePanel
          {...baseSimpleProps}
          routerBridgeStatus={{
            enabled: false,
            router_detected: false,
            session_file_active: false,
            desktop_portable: false,
          }}
        />
      </I18nextProvider>,
    );
    expect(screen.queryByRole("switch")).not.toBeInTheDocument();

    // 2. Simple Mode shows the bridge when router_detected is true and toggles cleanly.
    rerender(
      <I18nextProvider i18n={i18n}>
        <SimpleModePanel
          {...baseSimpleProps}
          routerBridgeStatus={{
            enabled: false,
            router_detected: true,
            session_file_active: false,
            desktop_portable: true,
          }}
        />
      </I18nextProvider>,
    );
    const simpleSwitch = screen.getByRole("switch", {
      name: /Permitir enlace local/i,
    });
    expect(simpleSwitch).toHaveAttribute("aria-checked", "false");
    expect(screen.queryByText(/data\/config/i)).not.toBeInTheDocument();
    fireEvent.click(simpleSwitch);
    expect(onToggleRouterBridge).toHaveBeenCalledWith(true);

    // 3. Portable hint renders when desktop_portable && enabled.
    rerender(
      <I18nextProvider i18n={i18n}>
        <SimpleModePanel
          {...baseSimpleProps}
          routerBridgeStatus={{
            enabled: true,
            router_detected: true,
            session_file_active: true,
            desktop_portable: true,
          }}
        />
      </I18nextProvider>,
    );
    expect(screen.getByText(/data\/config/i)).toBeInTheDocument();
    cleanup();

    // 4. Advanced Mode EnginePanel shows the bridge permanently even when not detected.
    const onAdvToggle = vi.fn().mockResolvedValue(undefined);
    render(
      <I18nextProvider i18n={i18n}>
        <EnginePanel
          engines={[acceptedEngine]}
          selectedEngine={acceptedEngine}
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
            router_detected: false,
            session_file_active: false,
            desktop_portable: false,
          }}
          onToggleRouterBridge={onAdvToggle}
          snapshot={null}
          logs={[]}
          logFilePath=""
          onRefreshLogs={vi.fn().mockResolvedValue(undefined)}
          onClearLogs={vi.fn().mockResolvedValue(undefined)}
          errorMsg={null}
        />
      </I18nextProvider>,
    );
    expect(
      screen.getByText(/SpeedIA Router no detectado/i),
    ).toBeInTheDocument();
    expect(screen.getByText(/^Inactivo$/i)).toBeInTheDocument();
    const advSwitch = screen.getByRole("switch", {
      name: /Permitir enlace local/i,
    });
    fireEvent.click(advSwitch);
    expect(onAdvToggle).toHaveBeenCalledWith(true);
  });

  it("TunerPanel gates share button on completed reports and manages imported community seed", async () => {
    await i18n.changeLanguage("es");
    const onShare = vi.fn().mockResolvedValue(undefined);
    const onImport = vi.fn().mockResolvedValue(undefined);
    const onClear = vi.fn();
    const onStart = vi.fn().mockResolvedValue(undefined);

    const sampleSeed: ImportedBenchReportPreview = {
      model_hash_matches: false,
      hardware_hash_matches: false,
      adjustments: ["Reduced gpu_layers from 40 to 0 for local hardware."],
      report: {
        schema: "speedia.bench_report.v1",
        schemaVersion: 1,
        speediaVersion: "0.2.2",
        createdAtUtc: "2027-01-02",
        hardware: {
          profile: {
            schema: "speedia-hw-profile",
            schemaVersion: 1,
            ramGb: 30,
            ramType: "ddr4",
            gpuMemoryType: "uma",
            cpuVendor: "amd",
            cpuCores: 6,
            cpuModel: "AMD Ryzen 5 7530U",
          },
          osFamily: "windows",
          cpuArch: "x86_64",
          gpuName: "AMD Radeon Graphics",
          gpuBackend: "vulkan",
          powerState: "ac",
          hardwareHash: "a".repeat(64),
        },
        model: {
          modelFastHash: "b".repeat(64),
          name: "gpt-oss-20b",
          architecture: "gptoss",
          quantization: "MXFP4_MOE",
          fileSizeBytes: 12109566496,
          isMoe: true,
          expertCount: 32,
          expertUsedCount: 4,
        },
        engine: { kind: "llama_cpp", version: "b13091", backends: ["vulkan"] },
        workload: {
          goal: "fast",
          workloadSignature: "p512_g128_r3",
          allowKvQualityLoss: false,
          extendedThermalTest: false,
          completed: true,
          throttlingDetected: false,
        },
        results: {
          defaultsPpTps: 81.2,
          defaultsTgTps: 11.2,
          heuristicPpTps: 79.1,
          heuristicTgTps: 13.4,
          chosenPpTps: 79.3,
          chosenTgTps: 13.52,
          tgDeltaVsDefaultsPercent: 20.71,
          ppDeltaVsDefaultsPercent: -2.34,
          defaultsWereAlreadyBest: false,
          heuristicWasAlreadyBest: false,
        },
        winningConfig: {
          threads: 6,
          gpuLayers: 0,
          ctxSize: 8192,
          batchSize: 512,
          ubatchSize: 512,
          flashAttn: "on",
          cacheTypeK: "f16",
          cacheTypeV: "f16",
          noMmap: false,
          mlock: false,
          noOpOffload: false,
          cpuMoe: false,
          nCpuMoe: null,
        },
      },
    };

    const baseReport = {
      schema: "speedia.tuner_report.v2",
      cache_key: {
        model_fast_hash: "c".repeat(64),
        quantization: "Q4_K_M",
        engine_version: "b13091",
        engine_backends: ["vulkan"],
        hardware_hash: "d".repeat(64),
        power_state: "ac",
        goal: "fast" as const,
        allow_kv_quality_loss: false,
        workload_signature: "p=512:n=128:r=3:ext=0",
        baseline_reference: "llama_defaults",
      },
      cache_key_digest: "abc",
      from_cache: false,
      completed: true,
      budget_exhausted: true,
      selected_goal: "fast" as const,
      model_name: "Demo",
      quantization: "Q4_K_M",
      engine_version: "b13091",
      power_state: "ac" as const,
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
    };

    const { rerender } = render(
      <I18nextProvider i18n={i18n}>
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
            report: baseReport,
          }}
          onStartOptimize={onStart}
          onCancelOptimize={vi.fn().mockResolvedValue(undefined)}
          onDiscardCheckpoint={vi.fn().mockResolvedValue(undefined)}
          onClearCache={vi.fn().mockResolvedValue(undefined)}
          onSelectProfile={vi.fn().mockResolvedValue(undefined)}
          onImportBenchSeed={onImport}
          onClearBenchSeed={onClear}
          onShareBenchReport={onShare}
          importedBenchSeed={sampleSeed}
        />
      </I18nextProvider>,
    );

    // Partial report hides Share button.
    expect(
      screen.queryByRole("button", { name: /Compartir reporte de bench/i }),
    ).not.toBeInTheDocument();

    // Seed card shows badges, adjustment, optimize, and remove actions.
    expect(screen.getByText(/Modelo distinto/i)).toBeInTheDocument();
    expect(screen.getByText(/Hardware distinto/i)).toBeInTheDocument();
    expect(
      screen.getByText(/Reduced gpu_layers from 40 to 0/i),
    ).toBeInTheDocument();

    fireEvent.click(
      screen.getByRole("button", { name: /Importar reporte/i }),
    );
    expect(onImport).toHaveBeenCalledTimes(1);

    fireEvent.click(
      screen.getByRole("button", { name: /Optimizar con este punto de partida/i }),
    );
    expect(onStart).toHaveBeenCalledWith(
      expect.objectContaining({
        force_rerun: true,
        seed_config: sampleSeed.report.winningConfig,
      }),
    );

    fireEvent.click(screen.getByRole("button", { name: /Quitar semilla/i }));
    expect(onClear).toHaveBeenCalledTimes(1);

    // Completed report shows Share button.
    rerender(
      <I18nextProvider i18n={i18n}>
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
            report: { ...baseReport, budget_exhausted: false },
          }}
          onStartOptimize={onStart}
          onCancelOptimize={vi.fn().mockResolvedValue(undefined)}
          onDiscardCheckpoint={vi.fn().mockResolvedValue(undefined)}
          onClearCache={vi.fn().mockResolvedValue(undefined)}
          onSelectProfile={vi.fn().mockResolvedValue(undefined)}
          onShareBenchReport={onShare}
        />
      </I18nextProvider>,
    );
    const shareBtn = screen.getByRole("button", {
      name: /Compartir reporte de bench/i,
    });
    fireEvent.click(shareBtn);
    expect(onShare).toHaveBeenCalledWith("fast");
  });

  it("ShareBenchReportDialog displays preview, warnings, copies JSON, saves file, and closes on Escape", async () => {
    await i18n.changeLanguage("es");
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });
    const onClose = vi.fn();
    const onSave = vi.fn().mockResolvedValue(undefined);

    const exportData: BenchReportExportResponse = {
      json: '{"schema":"speedia.bench_report.v1"}',
      suggested_filename: "speedia-bench-demo-q4.json",
      warnings: ["throttling"],
      report: {
        schema: "speedia.bench_report.v1",
        schemaVersion: 1,
        speediaVersion: "0.2.2",
        createdAtUtc: "2027-01-02",
        hardware: {
          profile: {
            schema: "speedia-hw-profile",
            schemaVersion: 1,
            ramGb: 30,
            ramType: "ddr4",
            gpuMemoryType: "uma",
            cpuVendor: "amd",
            cpuCores: 6,
            cpuModel: "AMD Ryzen 5 7530U",
          },
          osFamily: "windows",
          cpuArch: "x86_64",
          gpuName: "AMD Radeon Graphics",
          gpuBackend: "vulkan",
          powerState: "battery",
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
        engine: { kind: "llama_cpp", version: "b13091", backends: ["vulkan"] },
        workload: {
          goal: "fast",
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
          flashAttn: "on",
          cacheTypeK: "f16",
          cacheTypeV: "f16",
          noMmap: false,
          mlock: false,
          noOpOffload: false,
          cpuMoe: false,
          nCpuMoe: null,
        },
      },
    };

    render(
      <I18nextProvider i18n={i18n}>
        <ShareBenchReportDialog
          open={true}
          loading={false}
          data={exportData}
          error={null}
          savedPath={null}
          onClose={onClose}
          onSaveFile={onSave}
        />
      </I18nextProvider>,
    );

    expect(screen.getByRole("dialog")).toBeInTheDocument();
    expect(screen.getByText(/estrangulamiento térmico/i)).toBeInTheDocument();
    expect(screen.getByText(/ejecutó con batería/i)).toBeInTheDocument();
    expect(screen.getByText(BENCH_REPORT_ISSUE_URL)).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /Copiar JSON/i }));
    await waitFor(() => {
      expect(writeText).toHaveBeenCalledWith(exportData.json);
      expect(screen.getByText(/copiado al portapapeles/i)).toBeInTheDocument();
    });

    fireEvent.click(
      screen.getByRole("button", { name: /Guardar archivo \.json/i }),
    );
    expect(onSave).toHaveBeenCalledTimes(1);

    fireEvent.keyDown(window, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});
