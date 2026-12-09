# SpeedIA — Local AI Tuner & Launcher

[Leer en español (README.es.md)](README.es.md)

**SpeedIA** is a lightweight, open-source desktop application that inspects your hardware, measures real inference performance, and configures local AI engines (`llama.cpp` first, `Ollama` later) so any GGUF model runs at its best on your machine.

> **Status:** Early foundation (Stage 0). Hardware inspection, GGUF memory planning, engine management, and auto-tuning are scheduled across upcoming stages in [`docs/plan/`](docs/plan/00_CONTEXTO.md).

## Core Principles

- **Measure, don't guess:** real benchmarks drive tuning decisions.
- **Simple first, powerful later:** one-click optimization goals (`Fast`, `LongContext`, `Lightweight`) alongside full parameter control.
- **Transparent & local-only:** always shows generated engine commands; binds local endpoints strictly to `127.0.0.1` with zero telemetry.
- **Reversible & safe:** any temporary OS changes (power plan, process priority) are journaled and restored automatically, even after an unexpected crash.
- **OS-independent core:** domain logic lives in `speedia-core`, while OS adapters sit behind the `Platform` trait (Windows first; Linux and macOS adapters currently return unsupported).

## Repository Structure

```text
SpeedIA/
├─ Cargo.toml                  # Rust workspace
├─ crates/
│  ├─ speedia-core/            # Pure domain models, schemas, memory planner, tuner
│  ├─ speedia-engine/          # Engine trait, llama.cpp management & command builder
│  ├─ speedia-platform/        # Platform trait + Windows/Linux/macOS adapters
│  └─ speedia-cli/             # Development CLI (info, detect, plan, bench, run)
├─ src-tauri/                  # Tauri 2 desktop app
├─ ui/                         # React + TypeScript + Vite frontend (i18n: en/es)
├─ tests/fixtures/             # GGUF metadata & mock engine fixtures
├─ docs/                       # Architecture & stage plans
└─ .github/workflows/          # CI checks (fmt, clippy, test, UI, matrix builds)
```

## Prerequisites (Windows)

- **Rust** (stable, `x86_64-pc-windows-msvc` target, with `rustfmt` and `clippy`)
- **Microsoft C++ Build Tools** (*Desktop development with C++* workload, including MSVC & Windows 10/11 SDK)
- **Microsoft Edge WebView2 Runtime** (pre-installed on Windows 10/11)
- **Node.js** 24+ and npm

## Build, Test & Run

```powershell
# 1. Install UI dependencies and build frontend assets
cd ui
npm ci
npm run typecheck
npm run test
npm run build
cd ..

# 2. Check formatting, lints, tests, and build Rust workspace
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace

# 3. Run the development CLI or launch the Tauri desktop app (starts Vite + Tauri)
cargo run -p speedia-cli -- info
cd ui
npm run tauri dev
```

## Windows SmartScreen Notice

Initial releases are **not code-signed** with a commercial certificate. Windows Defender SmartScreen may display an *"Unknown publisher"* prompt when running downloaded binaries for the first time. You can verify downloaded archives against the published SHA-256 checksums on the GitHub Releases page or build directly from source.

## Contributing & Security

- Read [CONTRIBUTING.md](CONTRIBUTING.md) before opening a pull request.
- Read [SECURITY.md](SECURITY.md) for privacy guarantees and vulnerability reporting.
- See [CHANGELOG.md](CHANGELOG.md) for release notes and [LICENSE](LICENSE) (MIT).
