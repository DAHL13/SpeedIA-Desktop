# SpeedIA — Local AI Tuner & Launcher

[Leer en español (README.es.md)](README.es.md)

**SpeedIA** is a lightweight, open-source desktop application that inspects your hardware, measures real inference performance with `llama-bench`, and configures local AI engines (`llama.cpp` today, `Ollama` planned) so GGUF models run safely and reproducibly on your machine.

> **Status:** Release **`v0.2.0`** (Stages 0–7 complete). Includes the 3-step First-Run Wizard, unified Simple Mode (`Choose Model → Optimize → Launch`), catalog-driven Advanced Mode with tooltips, Model Explorer, Live Telemetry with zero idle polling, hardened loopback-only Local Web Panel (`127.0.0.1`), Windows safety journal & system tray, and CLI (`speedia-cli`).

---

## Who Is SpeedIA For?

- **Beginners running local LLMs** who want to know *whether a GGUF model fits in memory*, click **Optimize**, and launch a local chat UI without memorizing `llama.cpp` flags.
- **Power users & enthusiasts** who want honest `llama-bench` measurements against `llama.cpp` defaults, full visibility into the exact command line, catalog-driven parameter editing, reusable JSON profiles, and a scriptable CLI.

---

## Screenshots

> Screenshot placeholders per Decision D31 — see [`docs/img/README.md`](docs/img/README.md) for the capture checklist and filenames.

- **First-Run Wizard:** `docs/img/wizard-hardware.png`
- **Simple Mode (Model Explorer + Goal + Optimize):** `docs/img/simple-mode-overview.png`
- **Optimization Result & Launch / Chat UI Link:** `docs/img/simple-mode-optimize-result.png`
- **Advanced Mode Catalog & Tooltips:** `docs/img/advanced-catalog-tooltips.png`
- **Live Telemetry:** `docs/img/model-explorer-telemetry.png`
- **Local Web Panel (`127.0.0.1`):** `docs/img/web-panel-local.png`

---

## Installation (Windows x64)

Download one of the Windows packages from the GitHub Releases page (and verify its hash against `SHA256SUMS.txt`):

- **NSIS Installer (recommended):** `SpeedIA-0.2.0-windows-x64-setup.exe`
- **MSI Installer:** `SpeedIA-0.2.0-windows-x64.msi`
- **Portable Archive:** `SpeedIA-0.2.0-windows-x64-portable.zip` — extract anywhere and keep `portable.flag` beside `speedia.exe` so all settings, profiles, caches, and downloaded engines stay inside `./data/`.

### Windows SmartScreen Notice

Community releases are **not code-signed** with a commercial certificate. Windows Defender SmartScreen may display an *"Unknown publisher"* warning the first time you run a downloaded binary. Always verify downloaded archives against the published `SHA256SUMS.txt` checksums on GitHub Releases, or compile directly from source below.

---

## Quick Start (Simple Mode — 3 Steps)

On first launch, a 3-step **Setup Guide** checks your hardware, helps you install/verify `llama.cpp` (with visible SHA-256 and explicit acceptance) or pick an existing `llama-server.exe`, and lets you add your local `.gguf` folder. Then in **Simple Mode**:

1. **Choose Model** — Pick a `.gguf` model from the embedded **Model Explorer** (or browse a single file) to see its size, quantization, architecture (Dense vs. MoE), memory fit verdict, and ordered alternatives if memory is tight.
2. **Choose Goal & Optimize** — Select **Fast**, **Long Context**, or **Lightweight**, then click **Optimize** to measure real speeds with `llama-bench` (with live progress, cancel/resume checkpoints, and caching).
3. **Launch Server** — Click **Launch** to start `llama-server` strictly on `127.0.0.1`, inspect/copy the exact generated command, and click **Open Chat UI** to start chatting in your browser.

For a full walkthrough, read [`docs/GETTING_STARTED.md`](docs/GETTING_STARTED.md).

---

## What SpeedIA Measures — and What It Does Not

| Measured & Verified | Not Measured / Not Guaranteed |
| --- | --- |
| Real prompt processing (`pp512`) and token generation (`tg128`) via `llama-bench` | Model output quality, reasoning accuracy, or prompt benchmarks |
| Side-by-side comparison against **both** `llama.cpp` defaults and SpeedIA's heuristic baseline | Guaranteed speedup on every model (when `llama.cpp` defaults are already optimal, SpeedIA says so) |
| Upper-bound RAM/VRAM memory fit from GGUF headers (without loading tensor weights) | Cloud API latency or remote servers |
| Live local CPU, RAM, `/metrics` `tok/s`, and best-effort non-admin GPU/thermal sensors | Privileged kernel-driver sensor polling or remote telemetry |

---

## Real Benchmark Results (Honest Report)

Independent `llama-bench` verification from [`docs/pruebas/REPORTE_PRUEBAS_SpeedIA.md`](docs/pruebas/REPORTE_PRUEBAS_SpeedIA.md) on a real Windows laptop:

- **Host:** AMD Ryzen 5 7530U (6C/12T), 32 GiB DDR4-3200 dual-channel, AMD Radeon integrated GPU (Vulkan UMA), Windows 11 Pro (`26300`), AC power (`Balanced`, Modern Standby)
- **Engine:** `llama.cpp b13091` (Vulkan + CPU backends)
- **Method note:** Tested via `speedia-cli` across 3 clean repetitions per block (not yet confirmed with an alternated thermal round); `< 5%` change is treated as measurement noise.

| Model | Metric | Vanilla `llama.cpp` (median) | SpeedIA Tuned (median) | Delta | Meaningful Gain? |
| --- | --- | ---: | ---: | ---: | --- |
| `Llama-3.2-3B-Instruct-Q4_K_M` (light, dense) | `pp512` | `126.19 t/s` | `126.48 t/s` | `+0.23%` | **No** (< 5%, noise) |
| `Llama-3.2-3B-Instruct-Q4_K_M` (light, dense) | `tg128` | `19.75 t/s` | `20.39 t/s` | `+3.24%` | **No** (< 5%, noise — defaults already optimal) |
| `gpt-oss-20b-MXFP4` (heavy, MoE) | `pp512` | `86.67 t/s` | `80.73 t/s` | `-6.85%` | **Marginal negative** (5–10%) |
| `gpt-oss-20b-MXFP4` (heavy, MoE) | `tg128` | `12.40 t/s` | `13.51 t/s` | **`+8.95%`** | **Marginal positive** (discovered `-ngl 0` CPU-only on iGPU) |

**Key takeaway:** On `Llama-3.2-3B`, `llama.cpp`'s defaults were already optimal and SpeedIA did **not** beat noise. On `gpt-oss-20b` (20B MoE on an integrated GPU), SpeedIA automatically discovered that disabling iGPU offload (`-ngl 0`) improved generation speed by `+8.95%` (and `+6.67%` in live `llama-server` testing vs. the session vanilla reference) while bounding server context safely to `8192` tokens instead of allocating the full trained context.

---

## Core Features in `v0.2.0`

- **First-Run Wizard & Unified Simple Mode:** Hardware summary, verified `llama.cpp` setup, embedded Model Explorer, memory-fit warnings with actionable alternatives, one-click **Optimize**, and **Launch** with an **Open Chat UI** link.
- **Catalog-Driven Advanced Mode:** Every parameter, range, risk level, and bilingual tooltip comes from [`crates/speedia-core/data/param_catalog.json`](crates/speedia-core/data/param_catalog.json) (see the auto-generated [`docs/PARAMETERS.md`](docs/PARAMETERS.md)).
- **Model Explorer & Live Telemetry:** Fast header-only GGUF folder scanning, `Measured` / `Partial` / `Estimated` / `Unavailable` labels, and collapsible live telemetry with **zero background polling** when idle.
- **Hardened Local Web Panel (`127.0.0.1`):** Optional, disabled by default, 32-byte in-memory token -> `HttpOnly; SameSite=Strict` cookie, Host/Origin/CSRF protection, closed allowlist with opaque IDs, and live SSE updates. See [`docs/WEB_PANEL.md`](docs/WEB_PANEL.md).
- **Reversible Windows Safety & System Tray:** Temporary power-plan and process-priority changes are journaled in `restore.json` and reverted automatically on stop, exit, or crash recovery; supports dry-run mode and tray quick profile switching.
- **Accessible & Bilingual (`en` / `es`):** Keyboard navigation, managed modal focus, screen-reader chart summaries, `prefers-reduced-motion`, WCAG AA contrast, and automated `axe-core` + hardcoded-string test suites.

---

## Build, Test & Package from Source

### Prerequisites (Windows)

- **Rust** (stable, `x86_64-pc-windows-msvc`, with `rustfmt` and `clippy`)
- **Microsoft C++ Build Tools** (*Desktop development with C++* workload, MSVC & Windows 10/11 SDK)
- **Microsoft Edge WebView2 Runtime** (pre-installed on Windows 10/11)
- **Node.js** 24+ and npm

### Commands

```powershell
# 1. Install UI dependencies, check types/tests/a11y, and build frontend assets
cd ui
npm ci
npm run typecheck
npm run test
npm run build
npm audit --audit-level=moderate
cd ..

# 2. Check formatting, lints, tests, security audits, and build Rust workspace
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used
cargo test --workspace
cargo build --workspace
cargo audit
cargo deny check

# 3. Run the CLI or start the desktop app in dev mode
cargo run -p speedia-cli -- info
cd ui
npm run tauri dev

# 4. Build Windows installers (NSIS + MSI), portable ZIP, and SHA256SUMS.txt locally
powershell -ExecutionPolicy Bypass -File scripts/package-windows.ps1
```

---

## Documentation & Policies

- [Getting Started Guide](docs/GETTING_STARTED.md)
- [Parameter Glossary (auto-generated from catalog)](docs/PARAMETERS.md)
- [Frequently Asked Questions (FAQ)](docs/FAQ.md)
- [Local Web Panel Guide](docs/WEB_PANEL.md)
- [Manual Testing Guide](docs/manual-testing.md)
- [Security Policy & Local Web Panel Threat Model](SECURITY.md)
- [Contributing Guide](CONTRIBUTING.md)
- [Changelog](CHANGELOG.md)
- [License (MIT)](LICENSE) & [Third-Party Licenses](THIRD_PARTY_LICENSES.txt)
