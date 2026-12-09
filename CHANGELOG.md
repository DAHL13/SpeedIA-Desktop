# Changelog

All notable changes to **SpeedIA** will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- **Stage 0 — Repository Foundation:**
  - Rust workspace (`Cargo.toml`) with `speedia-core`, `speedia-platform`, `speedia-engine`, `speedia-cli`, and `src-tauri`.
  - `Platform` trait with Windows Stage 0 stubs (`WindowsPlatform`) and unsupported adapters for Linux (`LinuxPlatform`) and macOS (`MacOsPlatform`).
  - `Engine` trait (`EngineKind`, `EngineStatus`, `EngineCapabilities`, `EngineLaunchRequest`) enforcing loopback-only host validation.
  - Tauri 2 desktop app (`speedia-app`) paired with React 19 + TypeScript + Vite frontend in `ui/`.
  - Internationalization (`en` and `es`) with `i18next` / `react-i18next` and key-parity tests.
  - GitHub Actions CI workflow (`.github/workflows/ci.yml`) checking `rustfmt`, UI typecheck/tests/build, `clippy`, `cargo test`, Windows build, and Linux/macOS workspace checks.
  - Repository documentation and templates: `LICENSE` (MIT), `README.md`, `README.es.md`, `CONTRIBUTING.md`, `SECURITY.md`, `CHANGELOG.md`, `.gitignore`, issue templates, and `tests/fixtures/README.md`.
