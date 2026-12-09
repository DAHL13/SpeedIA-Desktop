# Changelog

All notable changes to **SpeedIA** will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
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
