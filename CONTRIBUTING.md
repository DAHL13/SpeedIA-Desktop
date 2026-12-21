# Contributing to SpeedIA

Thank you for contributing to **SpeedIA**! Please follow these conventions so the codebase stays clean, secure, accessible, and easy to verify.

## Development Setup

1. Install **Rust** (`stable`, with `rustfmt` and `clippy`), **Node.js 24+**, and platform prerequisites:
   - **Windows:** Microsoft C++ Build Tools (*Desktop development with C++*) and WebView2 Runtime.
   - **Linux:** `libwebkit2gtk-4.1-dev`, `build-essential`, `libxdo-dev`, `libssl-dev`, `libayatana-appindicator3-dev`, `librsvg2-dev`.
   - **macOS:** Xcode Command Line Tools.
2. Build the frontend first (`cd ui && npm ci && npm run build`) so `src-tauri/build.rs` can embed `ui/dist` into the binary.

## Architectural & Security Rules

- **`speedia-core` stays pure:** no OS-specific APIs and no UI/Tauri dependencies.
- **OS integration lives behind `Platform`:** all power-plan, battery, process-priority, hardware telemetry, and tray behavior belongs in `speedia-platform`.
- **Engine integration lives behind `Engine`:** inference backends (`llama.cpp`, later `Ollama`) implement `speedia_engine::Engine`.
- **Reversibility first:** every temporary OS change must go through a restoration journal (`restore.json`) and support rollback after unexpected shutdowns.
- **Local-only networking:** engine and web panel listeners must bind strictly to `127.0.0.1`.
- **Web panel closed allowlist (D21–D30):** never expose desktop administrative actions (downloads, binary acceptance, arbitrary paths, folder mutations, profile import/export, autotuning, or OS safety controls) over HTTP.
- **Production Rust discipline:** zero `unwrap()` or panic-prone indexing in library/binary crates (`-D clippy::unwrap_used`), bounded reads/writes, and newer-schema protection (`inspect_state_file_schema` / `ensure_writable_schema`) for persisted state files.
- **Catalog single source of truth:** if you update `crates/speedia-core/data/param_catalog.json`, provide both `en` and `es` labels/descriptions and regenerate `docs/PARAMETERS.md` using:
  ```powershell
  cargo run -q -p speedia-cli -- catalog --markdown | Out-File -Encoding utf8NoBOM docs/PARAMETERS.md
  ```
  (On Windows PowerShell 5.1, write UTF-8 LF without BOM; `speedia-core` tests verify `docs/PARAMETERS.md` matches the catalog.)

## Language, Localization & Accessibility

- Write code, comments, commit messages, and technical documentation in **English**.
- Keep all user-facing UI strings localized in both `en` (`ui/src/i18n/locales/en.json`) and `es` (`ui/src/i18n/locales/es.json`) with identical keys and placeholders. Automated tests (`index.test.ts`, `hardcodedStrings.test.ts`, `catalog.test.ts`) reject hardcoded visible strings and missing translations.
- Maintain keyboard navigability, visible `:focus-visible` outlines, WCAG AA contrast (`>= 4.5:1`), `prefers-reduced-motion` support, and zero `axe-core` violations (`Accessibility.test.tsx`).

## Commit Style

Use [Conventional Commits](https://www.conventionalcommits.org/) (e.g., `feat:`, `fix:`, `chore:`, `docs:`, `test:`, `ci:`).

## Required Checks Before Opening a PR

```powershell
# Frontend (from ui/)
npm run typecheck
npm run test
npm run build
npm audit --audit-level=moderate

# Rust workspace (from repo root)
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used
cargo test --workspace
cargo audit
cargo deny check
```
