# Changelog

All notable changes to **SpeedIA** will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- **Stage 5 — Autotuner (`llama-bench` Coordinate Descent & Cache):**
  - `speedia-core::tuner`: Added pure `llama-bench` argument builder (`build_llama_bench_args`), `-o json` parser with exact `samples_ts` median computation (`parse_llama_bench_json`, `compute_median`), multi-backend OOM detection (`is_oom_output`), Section 6.5 coordinate-descent optimizer (`run_autotune`) with 3% noise filtering, GPU OOM ceiling & backoff, battery/mobile extended thermal workloads & throttling detection, SHA-256 `bench_cache.json` (`speedia.bench_cache.v1`), atomic `tuner_checkpoint.json` (`speedia.tuner_checkpoint.v1`) for cancel/resume & time budget cutoffs, automatic generation of all three measured built-in profiles (`Fast`, `Long Context`, `Lightweight`), and estimated alternatives (`build_estimated_alternatives`).
  - `speedia-engine::bench`: Added `resolve_bench_binary` (enforcing user acceptance on managed installs), `probe_llama_bench`, `LlamaBenchDriver` (`BenchRunner` implementation with Windows Job Object containment, cancellation, timeout enforcement, and fallback warmup handling), `run_autotune_with_engine`, and `SpeediaPaths::{bench_cache_path, tuner_checkpoint_path}`.
  - `tests/fixtures/fake_llama_bench.rs` & `crates/speedia-engine/tests/bench_integration.rs`: Added pure-`std` fake `llama-bench` fixture and integration tests covering probing, optimization improvement over heuristics, cache hits, OOM backoff, throttling detection, heuristic-already-best confirmation, and mid-run cancel/resume.
  - `speedia-cli`: Implemented `speedia-cli bench <model.gguf>` with `--goal`, `--bench-bin`, `--budget-secs`, `--allow-kv-quality-loss`, `--no-cache`, `--resume`, `--extended-thermal`, `--repetitions`, `--n-prompt`, `--n-gen`, `--json`, live progress output, and `Ctrl+C` checkpoint preservation.
  - `src-tauri`: Added `TunerController`, 5 IPC commands (`get_tuner_status`, `start_autotune`, `cancel_autotune`, `clear_tuner_checkpoint`, `clear_bench_cache`), `tuner://progress` and `tuner://finished` events, automatic hydration of built-in profiles from `bench_cache.json`, and `Normal` process priority application for tuned `Lightweight` launches via `SystemGuard`.
  - `ui/`: Added `TunerPanel` (**Optimize** button, progress bar, cancel/resume/discard checkpoint, budget & `q8_0` KV options, plain-language tok/s headline, measured profiles, estimated alternatives, and trial table) across both Simple and Advanced modes, measured tok/s badges on Simple Mode profile cards, and full `en`/`es` localization.

## [0.1.0] - 2026-12-09

### Added
- **Stage 4 — Parameter Catalog, Profiles, Simple/Advanced MVP & Packaging:**
  - `speedia-core::catalog`: Added `crates/speedia-core/data/param_catalog.json` (`speedia.param_catalog.v1`, 17 parameters with aliases, numeric bounds, defaults, risk levels, Section 5.3 `benchmarked` flags, and `en`/`es` descriptions) as the single source of truth; refactored `speedia-core::engine_config::build_command` to resolve every flag from the catalog with zero hardcoded flags outside data.
  - `speedia-core::heuristics`: Implemented Section 6.6 initial heuristics (`suggest_threads`, `suggest_config`) adapting threads on battery, capping context at `min(model_max, planner_max, 8192)` for `Fast`, enabling `-fa` when supported, and gating `--no-mmap`/`--mlock` on generous RAM headroom.
  - `speedia-core::profile`: Added versioned `Profile` (`speedia.profile.v1`), `ProfileStore` (`speedia.profile_store.v1`, atomic `.tmp` + `sync_all` + `rename` persistence), three built-in profiles (`Fast`, `Long Context`, `Lightweight`), path-stripping JSON export, and loopback-enforced JSON import with ID deduplication.
  - `speedia-engine`: Added `SpeediaPaths::profiles_path()` (`profiles.json`) and cross-platform `Drop` implementation on `ProcessJobGuard` to keep Linux/macOS Clippy clean.
  - `speedia-cli`: Added `speedia-cli profile {list, suggest, use, export, import}` and `--profile <id>` on `speedia-cli run` with explicit CLI flag overrides.
  - `src-tauri`: Added 8 IPC commands (`get_param_catalog`, `list_profiles`, `set_active_profile`, `save_custom_profile`, `delete_custom_profile`, `export_profile_json`, `import_profile_json`, `launch_with_profile`), canonical `CommandPreviewResponse`, and system tray quick profile switching (`Switch Profile` / `Cambiar perfil`) that restarts an active engine cleanly.
  - `ui/`: Added Simple Mode (`SimpleModePanel`) as the default beginner experience (engine onboarding, model picker, Fast/Long Context/Lightweight cards, one-click Launch, verified command preview) alongside catalog-driven Advanced Mode (`AdvancedParamsPanel`) with diff comparison against profile defaults and JSON save/export/import.
  - Packaging & Release: Updated `src-tauri/tauri.conf.json` Windows NSIS/MSI bundle metadata, added `scripts/package-windows.ps1` (NSIS/MSI installer + `portable.flag` ZIP + `SHA256SUMS.txt`), and added `.github/workflows/release.yml` for tagged GitHub releases.
- **Stage 3 — Windows Integration & Safety:**
  - `speedia-core::restore`: Added pure versioned `RestoreJournal` (`speedia.restore_journal.v1`) persisted atomically via temp-file + `sync_all` + rename (and automatically deleted when empty), `ProcessPriority` (`normal`, `above_normal`, `high` — intentionally omitting `realtime`), `SystemTuningOptions`, `SafetyWarning` / `SafetyWarningCode`, and `DryRunRecord`.
  - `speedia-platform`: Extended `Platform` trait with `list_power_plans`, `process_priority`, and `is_process_running`; implemented `WindowsPlatform` power-plan management (`powercfg /getactivescheme`, `/list`, `/setactive` with strict GUID validation and locale-agnostic parsing, gracefully skipping missing High Performance schemes on Modern Standby systems) and Win32 `SetPriorityClass` / `GetPriorityClass` / `GetExitCodeProcess`; added `MockPlatform` simulator and thread-safe Section 6.4 `SystemGuard` (`apply_for_engine`, `update_engine_process`, `restore_all`, `recover_on_startup`, and global `dry-run` mode).
  - `speedia-engine`: Integrated `SystemGuard` and `restore.json` across `EngineManager` (`start`, `stop`, idle unload, startup timeout, crash, and auto-restart PID updates), added automatic `mlock` failure detection and retry without `--mlock` (`MlockFallback` warning), extended `tests/fixtures/fake_llama_server.rs` (`--simulate-mlock-fail`), and added 5 `MockPlatform` lifecycle safety integration tests.
  - `speedia-cli`: Added `speedia-cli system {status, recover}` and `--no-power-plan`, `--priority`, and `--system-dry-run` flags on `speedia-cli run` with pre-launch crash recovery.
  - `src-tauri` & `ui/`: Enabled Tauri 2 `tray-icon` (`src-tauri/src/tray.rs`) with live localized (`en`/`es`) status, start/stop toggle, open window, close-to-tray while engine is active, and safe quit cleanup; added 6 safety IPC commands, startup crash recovery banner, and `SystemSafetyPanel`.
  - `docs/manual-testing.md`: Added Stage 3 manual verification checklist.
- **Stage 2 — Engine Management (`llama.cpp`):**
  - `speedia-core::engine_config`: Pure `EngineConfig` (`speedia.engine_config.v1`), `--help` / `--version` runtime parsers (`parse_llama_help`, `parse_llama_version`), flag adaptation (including `-fa [on|off|auto]` vs boolean `-fa`, and `-lm`/`--load-mode` fallback for `--no-mmap`/`--mlock`), `build_command`, and `format_command_line`.
  - `speedia-engine::paths`: Standard (`directories`) and `portable.flag` (`data/`) path resolution.
  - `speedia-engine::download`: Runtime `ggml-org/llama.cpp` GitHub Releases API discovery with dynamic OS/arch/backend classification, HTTPS enforcement, byte-size and SHA-256 verification, Zip-Slip/path-traversal safe `.zip` and `.tar.gz` extraction, and companion `cudart-*` bundle installation.
  - `speedia-engine::discovery`: Engine discovery across custom user paths, managed downloads, and `PATH`, plus explicit user-acceptance enforcement before executing downloaded binaries.
  - `speedia-engine::job_object`: Windows Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) containment ensuring `llama-server` dies if SpeedIA exits or is force-killed.
  - `speedia-engine::logs`: Thread-safe rotating file logger (`llama-server.log` + `.1`..`.3`) and bounded in-memory log buffer for UI streaming.
  - `speedia-engine::manager` & `llama_cpp`: `EngineManager` and `LlamaCppEngine` (`Engine` trait) supporting single active model enforcement, `/health` and `/slots` polling, configurable idle unloading, optional auto-restart with attempt limit, and `tests/fixtures/fake_llama_server.rs` lifecycle integration tests.
  - `speedia-cli`: Implemented `speedia-cli engine {list,releases,download,accept,probe}` and `speedia-cli run <model.gguf>` with `--dry-run`, lifecycle flags, and `Ctrl+C` cleanup.
  - `src-tauri` & `ui/`: Added 13 engine IPC commands, live `engine://status` and `engine://log` events, `RunEvent::Exit` shutdown cleanup, and localized (`en`/`es`) `EnginePanel` with selector, release downloader, command preview/copy, lifecycle controls, and live log viewer.
  - `docs/manual-testing.md`: Added Stage 2 manual integration testing guide.
- **Stage 1 — Hardware Detection, GGUF Reader, and Memory Planner:**
  - `speedia-core::hardware`: Serializable `HardwareFingerprint` (`speedia.hardware.v1`) with `Detected<T>`, WMI `Win32_PhysicalMemory` interpreter, integrated/dedicated GPU classifier, `llama.cpp --list-devices` parser, and device merging logic.
  - `speedia-core::gguf`: Streaming GGUF v2/v3 header and metadata KV reader (`ModelInfo`, `speedia.model.v1`, `QuantizationType`, SHA-256 fast hash) that never reads tensor payloads, verified against binary fixtures in `tests/fixtures/`.
  - `speedia-core::planner`: Memory planner (`speedia.plan.v1`) implementing Stage 1 KV cache (`f16`, `q8_0`, `q4_0`), OS reserve, and compute buffer formulas, separate RAM/VRAM budgeting for dedicated GPUs, max fitting context search, ordered alternatives, and `llama.cpp` KV log / `--fit` contrast parsers.
  - `speedia-platform`: `sysinfo` CPU/RAM/OS detection, Windows `GetSystemPowerStatus`, `Win32_PhysicalMemory` WMI queries, and DXGI adapter enumeration via `WindowsPlatform`.
  - `speedia-engine::probe`: Discovery and `--help` / `--list-devices` / `--fit` / `llama-fit-params` probing helpers.
  - `speedia-cli`: Implemented `speedia-cli detect` and `speedia-cli plan <model.gguf>` with `--json`, `--ctx`, `--kv-type`, `--engine-bin`, and `--compare-log`.
  - `src-tauri` & `ui/`: Added `detect_hardware` and `plan_model` IPC commands, `tauri-plugin-dialog` file picker, and localized (`en`/`es`) hardware + memory planner screen.
- **Stage 0 — Repository Foundation:**
  - Rust workspace (`Cargo.toml`) with `speedia-core`, `speedia-platform`, `speedia-engine`, `speedia-cli`, and `src-tauri`.
  - `Platform` trait with Windows Stage 0 stubs (`WindowsPlatform`) and unsupported adapters for Linux (`LinuxPlatform`) and macOS (`MacOsPlatform`).
  - `Engine` trait (`EngineKind`, `EngineStatus`, `EngineCapabilities`, `EngineLaunchRequest`) enforcing loopback-only host validation.
  - Tauri 2 desktop app (`speedia-app`) paired with React 19 + TypeScript + Vite frontend in `ui/`.
  - Internationalization (`en` and `es`) with `i18next` / `react-i18next` and key-parity tests.
  - GitHub Actions CI workflow (`.github/workflows/ci.yml`) checking `rustfmt`, UI typecheck/tests/build, `clippy`, `cargo test`, Windows build, and Linux/macOS workspace checks.
  - Repository documentation and templates: `LICENSE` (MIT), `README.md`, `README.es.md`, `CONTRIBUTING.md`, `SECURITY.md`, `CHANGELOG.md`, `.gitignore`, issue templates, and `tests/fixtures/README.md`.
