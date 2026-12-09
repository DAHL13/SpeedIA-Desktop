# Contributing to SpeedIA

Thank you for contributing to **SpeedIA**! Please follow these conventions so the codebase stays clean, portable, and easy to verify.

## Development Setup

1. Install **Rust** (`stable`, with `rustfmt` and `clippy`), **Node.js 24+**, and platform prerequisites:
   - **Windows:** Microsoft C++ Build Tools (*Desktop development with C++*) and WebView2 Runtime.
   - **Linux:** `libwebkit2gtk-4.1-dev`, `build-essential`, `libxdo-dev`, `libssl-dev`, `libayatana-appindicator3-dev`, `librsvg2-dev`.
   - **macOS:** Xcode Command Line Tools.
2. Build the frontend first (`cd ui && npm ci && npm run build`) so `src-tauri` can embed `ui/dist`.

## Architectural Rules

- **`speedia-core` stays pure:** no OS-specific APIs and no UI/Tauri dependencies.
- **OS integration lives behind `Platform`:** all power-plan, battery, process-priority, and tray behavior belongs in `speedia-platform`.
- **Engine integration lives behind `Engine`:** inference backends (`llama.cpp`, later `Ollama`) implement `speedia_engine::Engine`.
- **Reversibility first:** every temporary OS change must go through a restoration journal and support rollback after unexpected shutdowns.
- **Local-only networking:** engine and web panel listeners must bind strictly to `127.0.0.1`.

## Language & Localization

- Write code, comments, commit messages, and technical documentation in **English**.
- Keep all user-facing UI strings localized in both `en` (`ui/src/i18n/locales/en.json`) and `es` (`ui/src/i18n/locales/es.json`) with matching keys.

## Commit Style

Use [Conventional Commits](https://www.conventionalcommits.org/) (e.g., `feat:`, `fix:`, `chore:`, `docs:`, `test:`, `ci:`).

## Required Checks Before Opening a PR

```powershell
# Frontend (from ui/)
npm run typecheck
npm run test
npm run build

# Rust workspace (from repo root)
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```
