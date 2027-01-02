# Getting Started with SpeedIA

This guide walks a new user from installation to running an optimized local GGUF model in under five minutes—no prior `llama.cpp` flag knowledge required.

---

## 1. Install SpeedIA (`v0.2.3` — Windows x64; Linux & macOS Experimental)

Download the Windows package from the GitHub Releases page and verify its SHA-256 checksum against `SHA256SUMS.txt`:

- **Windows x64 (published in `v0.2.3` — Decision D45):** NSIS installer (`-setup.exe`, recommended), MSI installer (`.msi`), or Portable ZIP (`-portable.zip` with `portable.flag` -> `./data/`).
- **Linux & macOS (experimental — built from source):** Not yet verified on real hardware and not published in `v0.2.3` GitHub Releases. CI dry-runs test packaging for `linux-x64` and `macos-arm64`; `linux-arm64` and `macos-x64` are source-only. See the repository `README.md` to build from source.

> **Unsigned release notice:** Community release binaries are not code-signed or notarized. Windows Defender SmartScreen (*"Windows protected your PC"*) and macOS Gatekeeper (on locally built unsigned bundles) may warn on first run. Verify downloaded archives against `SHA256SUMS.txt` on GitHub Releases before running, or build directly from source.

---

## 2. Complete the 3-Step First-Run Wizard

When SpeedIA opens for the first time (or anytime you click **Setup Guide** / **Asistente** in the top bar), the 3-step wizard guides you through:

1. **Your PC (Hardware Check):** Displays your CPU, available vs. total RAM, detected GPU(s), and power source (AC vs. battery) in plain language. SpeedIA uses this to check whether models fit safely in memory.
2. **Inference Engine (`llama.cpp` or `Ollama`):**
   - Choose between **`llama.cpp`** (local `.gguf` files with SHA-256 verified downloads and automatic speed tuning) or **`Ollama`** (existing local Ollama installation managed by SpeedIA on loopback `127.0.0.1`).
   - For **`llama.cpp`**: click **Check llama.cpp Releases** to list official `ggml-org/llama.cpp` builds compatible with your system (Vulkan, CUDA, or CPU), inspect the published **SHA-256** checksum, download, and explicitly check the acceptance box before SpeedIA executes the binary — or click **Browse llama-server** if you already have a local build.
   - For **`Ollama`**: SpeedIA never downloads Ollama or opens your browser. If it is not installed yet, copy the displayed address (`https://ollama.com/download`), install it manually, and click **Refresh Ollama** (or **Browse ollama executable**).
3. **Models:**
   - With **`llama.cpp`**: click **Add Folder** to pick a local directory containing `.gguf` files (for example `C:\Models`). SpeedIA reads only GGUF headers (never full multi-gigabyte tensor weights) to show file size, quantization, architecture (Dense vs. MoE), memory fit, and speed.
   - With **`Ollama`**: SpeedIA lists the models already stored in your local Ollama installation (no GGUF folder required).
   - If you have no models yet, SpeedIA shows an **indicative file-size recommendation** based on your current free RAM (and dedicated GPU VRAM if present) along with a plain-language explanation of quantization.

You can skip the wizard at any step and return to it later from the header.

---

## 3. Simple Mode: 3 Steps from Model to Chat

Simple Mode is the default screen and unifies the entire workflow:

### Step 1 — Choose Model
- Select any `.gguf` model from your scanned folders (filter by name, memory fit, quantization, or performance), or browse a single `.gguf` file directly.
- SpeedIA immediately evaluates memory fit:
  - **Fits comfortably** — Safe to run with generous headroom.
  - **Fits with tight headroom** — Runs, but close heavy background apps and review the suggested alternatives.
  - **Does not fit in available memory** — Shows ordered actionable alternatives (smaller context, quantized KV cache, CPU/GPU split, MoE offload, or smaller quantization such as `Q4_K_M` / `Q3_K_M`).

### Step 2 — Choose Goal & Optimize
- Pick one of the three built-in goals:
  - **Fast** — Maximizes token generation speed with a balanced context window (up to 8K).
  - **Long Context** — Prioritizes larger context (up to 32K when memory allows, using `q8_0` KV cache if supported).
  - **Lightweight** — Reduces CPU threads and context (2K) for lower RAM use, cooler thermals, and quieter fans.
- Click **Optimize** to run real `llama-bench` measurements on your PC:
  - SpeedIA measures `llama.cpp` defaults, the heuristic baseline, and safe candidate variations (threads, GPU layers, batch/micro-batch, Flash Attention, and optionally `q8_0` KV cache), ignoring changes smaller than the 3% noise floor.
  - You can **Cancel** at any time; progress is saved in a checkpoint so you can **Resume** later.
  - Results are cached in `bench_cache.json` so re-selecting the model applies the tuned settings immediately.
  - When finished, SpeedIA shows a plain-language result (for example, *"Your PC reaches ~13.5 tokens/s with this model"*), explicitly tagged **Measured** or **Estimated**, alongside how it compares to `llama.cpp` defaults and the heuristic baseline.

### Step 3 — Launch Server
- Click **Launch** to start `llama-server` strictly on `127.0.0.1` with your tuned profile.
- Inspect the **Generated Command** box (marked **Matches running command** while active) or copy it to run manually.
- Once status turns **Running**:
  - With **`llama.cpp`** running, click **Open Chat UI** to open `llama-server`'s built-in local chat interface in your browser, or click **Copy URL** to connect any OpenAI-compatible local client to `http://127.0.0.1:<port>`. Note that `llama-server` enables an ephemeral `--api-key` by default (`SPD-01`): click **Copy API key** for external clients, enable the opt-in **Allow local bridge** switch for same-user **SpeedIA Router**, or disable API-key protection in **Advanced Mode** if desired.
  - With **`Ollama`** running, SpeedIA hides **Open Chat UI** (since Ollama's root URL is an API status endpoint, not a chat page), shows **Copy API URL**, and prints the terminal command to chat (`ollama run <model>`, adding `OLLAMA_HOST=127.0.0.1:<port>` whenever the port differs from `11434`).

---

## 4. Going Further

- **Live Telemetry:** Expand **Show Telemetry** to inspect live CPU, RAM, generation/prompt `tok/s`, GPU usage, and thermal readings (collapsed by default with **zero background polling** when idle).
- **System Tray Quick Switch:** Closing the window while the engine is running minimizes SpeedIA to the system tray, where you can view status, switch profiles, stop the engine, or quit cleanly (restoring any temporary power-plan or process-priority changes).
- **Advanced Mode:** Switch to **Advanced** in the top bar for the full catalog-driven parameter editor (every control has hover/keyboard tooltips), profile diff table, custom JSON profile export/import, engine probing, and OS safety/dry-run controls. See [PARAMETERS.md](PARAMETERS.md) for the complete generated glossary.
- **Local Web Panel:** Control and monitor SpeedIA from a local browser tab on `127.0.0.1`. See [WEB_PANEL.md](WEB_PANEL.md).
- **Using Ollama Instead of `llama.cpp`:** In the First-Run Wizard, Simple Mode, or Advanced Mode, click **Ollama** in the engine backend switcher. SpeedIA auto-detects your local `ollama` installation (or lets you browse to it), lists locally pulled models with coarse **Size estimate** memory indicators (**Cannot determine** whenever size or available memory is unknown), shows only the profile settings that apply to Ollama (`Context`, `KV`, `FA`), binds `ollama serve` strictly to `127.0.0.1:<port>` (default `11434`), applies settings via verified `OLLAMA_*` environment variables, and displays the exact launch configuration before starting.
- **Share or Import Community Benchmark Reports (`speedia.bench_report.v1`):** After a completed **Optimize** run in the desktop app, click **Share bench report** (*Compartir reporte de bench*) to inspect the exact anonymized JSON (zero local paths, usernames, hostnames, emails, or IP addresses), copy or save it as `.json`, and optionally submit it via the GitHub Issue template. To test someone else's winning parameters as a starting seed on your own machine, click **Import report (.json)** in the **Optimize** options panel (desktop only — SpeedIA always re-measures locally with `llama-bench` and never treats imported speeds as local results).
- **Command-Line Interface (`speedia-cli`):**
  ```powershell
  speedia-cli detect
  speedia-cli models scan C:\Models
  speedia-cli plan C:\Models\model.gguf
  speedia-cli bench C:\Models\model.gguf --goal fast
  speedia-cli bench-report export C:\Models\model.gguf --out report.json
  speedia-cli bench-report inspect report.json
  speedia-cli bench C:\Models\model.gguf --from-report report.json
  speedia-cli run C:\Models\model.gguf --profile builtin:fast
  speedia-cli engine probe --engine ollama
  speedia-cli run --engine ollama qwen2.5:3b --ctx 8192 --dry-run
  ```
