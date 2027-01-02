<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/img/brand/speedia-desktop-lockup-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="docs/img/brand/speedia-desktop-lockup-light.svg" />
    <img alt="SpeedIA Desktop" src="docs/img/brand/speedia-desktop-lockup-light.svg" width="320" />
  </picture>
</p>

# SpeedIA — Local AI Tuner & Launcher

[Leer en español (README.es.md)](README.es.md)

**SpeedIA** is a lightweight, open-source desktop application that inspects your hardware, measures real inference performance with `llama-bench`, and configures local AI engines (`llama.cpp` and `Ollama`) so models run safely and reproducibly on Windows, Linux, and macOS.

> **Status:** Stages 0–8 complete (`v0.2.2` Public Beta publishes **Windows x64** binaries only — Decision **D45**; **Linux and macOS are experimental** and built from source). Includes the 3-step First-Run Wizard, unified Simple Mode (`Choose Model → Optimize → Launch`), selectable `llama.cpp` and `Ollama` backends strictly on `127.0.0.1` (`llama-server` enables ephemeral `--api-key` protection by default — `SPD-01` — with a **Copy API key** button, Advanced Mode toggle, and opt-in 1-click **SpeedIA Router** local bridge), catalog-driven Advanced Mode with tooltips, Model Explorer, Live Telemetry with zero idle polling, hardened loopback-only Local Web Panel (`127.0.0.1`), reversible OS safety journal & system tray, and CLI (`speedia-cli`).

---

## Who Is SpeedIA For?

- **Beginners running local LLMs** who want to know *whether a GGUF model fits in memory*, click **Optimize**, and launch a local chat UI without memorizing `llama.cpp` flags.
- **Power users & enthusiasts** who want honest `llama-bench` measurements against `llama.cpp` defaults, full visibility into the exact command line, catalog-driven parameter editing, reusable JSON profiles, and a scriptable CLI.

---

## Screenshots

| First-Run Wizard (Light) | Simple Mode & Model Explorer (Light) |
| --- | --- |
| ![SpeedIA Desktop First-Run Wizard](docs/img/wizard-hardware.png) | ![SpeedIA Desktop Simple Mode](docs/img/simple-mode-overview.png) |

| Optimize Result & Profiles (Dark) | Launch Server, API Key & Verified Command (Light) |
| --- | --- |
| ![SpeedIA Desktop Optimize Result](docs/img/simple-mode-optimize-result.png) | ![SpeedIA Desktop Launch Server with API Key](docs/img/simple-mode-launch.png) |

| Advanced Mode Catalog & Tooltips (Light) | Engine Security & Local SpeedIA Router Bridge (Dark) |
| --- | --- |
| ![SpeedIA Desktop Advanced Mode](docs/img/advanced-catalog-tooltips.png) | ![SpeedIA Desktop Engine Security and Local SpeedIA Router Bridge](docs/img/engine-router-bridge.png) |

| Live Telemetry & Resource History (Dark) | Local Web Panel `127.0.0.1` (Light) |
| --- | --- |
| ![SpeedIA Desktop Live Telemetry](docs/img/model-explorer-telemetry.png) | ![SpeedIA Desktop Local Web Panel](docs/img/web-panel-local.png) |

> Captured from the `v0.2.2` production `ui/dist/` bundle under SpeedIA's strict CSP (`style-src 'self'`) using real hardware and benchmark measurements from [`docs/pruebas/REPORTE_PRUEBAS_SpeedIA.md`](docs/pruebas/REPORTE_PRUEBAS_SpeedIA.md) (no PII, redacted `--api-key`, no active Web Panel tokens). See [`docs/img/README.md`](docs/img/README.md).

---

## Installation (`v0.2.2` — Windows x64; Linux & macOS Experimental)

Download the Windows package from the GitHub Releases page and verify its hash against `SHA256SUMS.txt`:

- **Windows x64 (published in `v0.2.2` releases — Decision D45):**
  - **NSIS Installer (recommended):** `SpeedIA-<version>-windows-x64-setup.exe`
  - **MSI Installer:** `SpeedIA-<version>-windows-x64.msi`
  - **Portable Archive:** `SpeedIA-<version>-windows-x64-portable.zip` — extract anywhere and keep `portable.flag` beside `speedia.exe` so all settings, profiles, caches, and downloaded engines stay inside `./data/`.
  - **Standalone CLI Archive:** `SpeedIA-<version>-windows-x64-cli.zip` — headless `speedia-cli.exe` for scripting, planning, benchmarking, and exporting `speedia-hw-profile` v1 JSON (`speedia-cli hw-profile`).
- **Linux & macOS (experimental — built from source):**
  - Linux and macOS support has not yet been verified on real hardware and is **not attached to `v0.2.2` GitHub Releases**. CI dry-runs (`release.yml` with `dry_run: true`) verify packaging for `linux-x64` (`.AppImage`, `.deb`, `-portable.tar.gz`, `-cli.tar.gz`) and `macos-arm64` (`.dmg`, `-app.tar.gz`, `-cli.tar.gz`). `linux-arm64` and `macos-x64` are source-only. See the build instructions below to compile locally.

### Unsigned Release Notice (Windows SmartScreen & Local macOS Builds)

Community releases are **not code-signed or notarized** with commercial certificates. Windows Defender SmartScreen (*"Unknown publisher"*) may warn the first time you run a downloaded binary (and macOS Gatekeeper may prompt on locally built unsigned `.app`/`.dmg` bundles). Always verify downloaded archives against the published `SHA256SUMS.txt` checksums on GitHub Releases, or compile directly from source below.

---

## Quick Start (Simple Mode — 3 Steps)

On first launch, a 3-step **Setup Guide** checks your hardware, lets you choose between **`llama.cpp`** (with published SHA-256 verification and explicit acceptance, or browsing a local `llama-server` binary) and **`Ollama`** (local installation, no download or automatic browser launch), and lets you add your local `.gguf` folder (or view local Ollama models). Then in **Simple Mode**:

1. **Choose Model** — Pick a `.gguf` model from the embedded **Model Explorer** (or browse a single file) to see its size, quantization, architecture (Dense vs. MoE), memory fit verdict, and ordered alternatives if memory is tight. With Ollama, pick from locally pulled models (shown with coarse **Size estimate** labels).
2. **Choose Goal & Optimize** — For `llama.cpp`, select **Fast**, **Long Context**, or **Lightweight**, then click **Optimize** to measure real speeds with `llama-bench` (with live progress, cancel/resume checkpoints, and caching). With Ollama, profiles show only applicable settings (`Context`, `KV`, `FA`).
3. **Launch Server** — Click **Launch** to start `llama-server` or `ollama serve` strictly on `127.0.0.1` and inspect/copy the exact generated command. When **`llama.cpp`** is running, click **Open Chat UI** to open its local chat interface; when **`Ollama`** is running, use **Copy API URL** and the shown `ollama run <model>` command.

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

## Core Features in `v0.2.2`

- **First-Run Wizard & Unified Simple Mode:** Hardware summary, verified `llama.cpp` setup, embedded Model Explorer, memory-fit warnings with actionable alternatives, one-click **Optimize**, and **Launch** with an **Open Chat UI** link.
- **Catalog-Driven Advanced Mode:** Every parameter, range, risk level, and bilingual tooltip comes from [`crates/speedia-core/data/param_catalog.json`](crates/speedia-core/data/param_catalog.json) (see the auto-generated [`docs/PARAMETERS.md`](docs/PARAMETERS.md)).
- **Model Explorer & Live Telemetry:** Fast header-only GGUF folder scanning, `Measured` / `Partial` / `Estimated` / `Unavailable` labels, and collapsible live telemetry with **zero background polling** when idle.
- **Hardened Local Web Panel (`127.0.0.1`):** Optional, disabled by default, one-time 32-byte in-memory token (**Generate New Link** for extra tabs) -> `HttpOnly; SameSite=Strict` cookie (12-hour absolute expiration), `Host`/`Origin`/CSRF/`Sec-Fetch-Site` protection, closed allowlist with opaque IDs, live SSE updates with explicit `Measured`/`Partial`/`Estimated` badges, and `llama.cpp`-only engine control (neither starts nor stops Ollama, returning `409`). See [`docs/WEB_PANEL.md`](docs/WEB_PANEL.md).
- **Multi-Engine Support (`llama.cpp` + `Ollama`):** Switch between managed/local `llama.cpp` builds and a local `Ollama` installation in both the desktop UI and `speedia-cli` (`--engine ollama`). SpeedIA strips inherited `OLLAMA_*` variables (preserving only a validated local `OLLAMA_MODELS`), configures Ollama strictly on `127.0.0.1` via verified `OLLAMA_*` variables (`OLLAMA_HOST`, `OLLAMA_CONTEXT_LENGTH`, `OLLAMA_FLASH_ATTENTION`, `OLLAMA_KV_CACHE_TYPE`, `OLLAMA_KEEP_ALIVE`, `OLLAMA_NUM_PARALLEL`, `OLLAMA_MAX_LOADED_MODELS`, `OLLAMA_NO_CLOUD`), discovers local Ollama models, and transparently lists any `llama.cpp`-only flags that are omitted.
- **OS Safety & System Tray (Windows primary; Linux & macOS experimental from source):** Temporary power-plan (`powercfg` on Windows, `powerprofilesctl` on Linux; safely skipped without `sudo` on macOS) and process-priority (`SetPriorityClass` / POSIX `nice`, defaulting to `Normal` without privileges on Linux/macOS per D44) changes are journaled in `restore.json` and reverted automatically on stop, exit, or crash recovery. Child processes are contained via Windows Job Objects or Unix process groups (`setpgid`/`killpg` + Linux `PR_SET_PDEATHSIG`; **macOS caveat (D43):** `PR_SET_PDEATHSIG` does not exist on macOS, so a force-killed SpeedIA process cannot guarantee stopping child engines).
- **Accessible, Bilingual (`en` / `es`) & Official Ecosystem Design:** Light & Dark themes (Petróleo & Cian on Zinc canvas, `Orbital-S` brand mark, and `Orbi` mascot following `SPEEDIA_DESIGN_SYSTEM.md`), keyboard navigation, managed modal focus, screen-reader chart summaries, `prefers-reduced-motion`, WCAG AA contrast in both themes, automated `axe-core` + hardcoded-string test suites, and one-click `speedia-hw-profile` v1 JSON export (`hw_profile.json` + clipboard) for **SpeedIA Web** and **SpeedIA Router**.

---

## Build, Test & Package from Source

### Prerequisites

- **All platforms:** **Rust** (stable, with `rustfmt` and `clippy`) and **Node.js** 24+ with npm.
- **Windows:** Microsoft C++ Build Tools (*Desktop development with C++* workload, MSVC & Windows 10/11 SDK) and Microsoft Edge WebView2 Runtime (pre-installed on Windows 10/11).
- **Linux (experimental):** `libwebkit2gtk-4.1-dev`, `build-essential`, `libxdo-dev`, `libssl-dev`, `libayatana-appindicator3-dev`, `librsvg2-dev`, `patchelf`.
- **macOS (experimental):** Xcode Command Line Tools.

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

# 4. Build installers / bundles and SHA256SUMS locally
# Windows:
powershell -ExecutionPolicy Bypass -File scripts/package-windows.ps1
# Linux (AppImage, DEB, portable tarball):
bash ./scripts/package-linux.sh
# macOS (DMG, .app tarball):
bash ./scripts/package-macos.sh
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
