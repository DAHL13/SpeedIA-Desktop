# Changelog

All notable changes to **SpeedIA** will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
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
