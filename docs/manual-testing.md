# SpeedIA — Manual Integration Testing Guide

This document describes step-by-step manual checks with a real `llama.cpp` binary and a small real GGUF model on Windows.

---

## Stage 2 — Engine Management (`llama.cpp`)

### 1. Prerequisites
- Build the UI and workspace:
  ```powershell
  Push-Location ui; npm run build; Pop-Location
  cargo build --workspace
  ```
- Have a small local GGUF model ready (for example `stories15M-q4_0.gguf` or any 1B–3B GGUF model).

### 2. Release Discovery, Download, Verification, and Probing (CLI)
1. List compatible `ggml-org/llama.cpp` releases for the host OS/architecture:
   ```powershell
   .\target\debug\speedia-cli.exe engine releases
   ```
   Verify that compatible backends (e.g., `vulkan`, `cuda`, `cpu`) and SHA-256 digests are listed dynamically.
2. Download a backend build (for example `vulkan` or `cpu`), verify its SHA-256 in the output/manifest, and explicitly accept it in a separate step:
   ```powershell
   .\target\debug\speedia-cli.exe engine download --backend vulkan
   .\target\debug\speedia-cli.exe engine list
   .\target\debug\speedia-cli.exe engine accept <engine-id>
   ```
   Confirm that HTTPS, exact byte size, and SHA-256 digest verification succeed and `llama-server.exe` is extracted under `%LOCALAPPDATA%\SpeedIA\SpeedIA\data\engines\llama.cpp\`.
3. Probe the installed binary:
   ```powershell
   .\target\debug\speedia-cli.exe engine probe
   ```
   Confirm version, supported flags count (`--help`), Flash Attention style, `--fit` / `llama-fit-params`, and `--list-devices` output.

### 3. Live Loopback Inference & Clean Stop
1. Preview the generated command without launching:
   ```powershell
   .\target\debug\speedia-cli.exe run <path-to-model.gguf> --port 18080 --ctx 512 --ngl 99 --flash-attn auto --dry-run
   ```
2. Launch the server with a 15-second inactivity timeout (or stop manually with `Ctrl+C`):
   ```powershell
   .\target\debug\speedia-cli.exe run <path-to-model.gguf> --port 18080 --ctx 512 --ngl 99 --flash-attn auto --idle-timeout 15
   ```
3. In another terminal, verify `/health` and inference strictly on `127.0.0.1`:
   ```powershell
   curl.exe -sS http://127.0.0.1:18080/health
   curl.exe -sS -X POST -H "Content-Type: application/json" -d "{\"prompt\":\"Once upon a time\",\"n_predict\":12}" http://127.0.0.1:18080/completion
   ```
4. Stop with `Ctrl+C` (or wait 15 seconds for idle unload) and confirm `llama-server.exe` exits and port `18080` closes.

### 4. Windows Job Object Force-Kill Verification
1. Start the server in the background:
   ```powershell
   $cli = Start-Process -FilePath ".\target\debug\speedia-cli.exe" -ArgumentList @("run", "<path-to-model.gguf>", "--port", "18081") -PassThru
   ```
2. Wait until `http://127.0.0.1:18081/health` returns `{"status":"ok"}`, and note the child `llama-server.exe` PID.
3. Force-kill SpeedIA:
   ```powershell
   Stop-Process -Id $cli.Id -Force
   ```
4. Confirm within 1–2 seconds that the `llama-server.exe` process also terminated and port `18081` is closed.

### 5. Desktop UI Verification
1. Launch the desktop app (`cd ui; npm run tauri dev`).
2. In **Inference Engine (llama.cpp)**:
   - Verify the discovered/downloaded binary appears in the selector and **Probe Flags** displays version, backends, and flag count.
   - Verify **Generated Command** updates live and **Copy** copies the exact command line.
   - Click **Start Server**, confirm status transitions `Starting` -> `Running` with PID and `http://127.0.0.1:8080`, watch live logs stream, and click **Stop Server** to stop cleanly.

---

## Stage 3 — Windows Integration & Safety

### 1. Power Plan & Journal Inspection (CLI)
1. Inspect the active Windows power plan, High Performance plan availability, and `restore.json` status:
   ```powershell
   .\target\debug\speedia-cli.exe system status
   ```
   On Modern Standby laptops without a High Performance plan, verify SpeedIA lists the active plan (e.g., `Equilibrado`) and reports that High Performance is absent without modifying OS plans.
2. Preview system adjustments in `dry-run` mode without touching Windows or creating `restore.json`:
   ```powershell
   .\target\debug\speedia-cli.exe run <path-to-model.gguf> --dry-run
   ```

### 2. Process Priority & Normal Restoration
1. Launch the server with elevated priority (`--priority high`) and a short idle timeout:
   ```powershell
   .\target\debug\speedia-cli.exe run <path-to-model.gguf> --port 18080 --priority high --idle-timeout 15
   ```
2. While running, inspect `llama-server.exe` priority in PowerShell or Task Manager (`PriorityClass=High`) and confirm `%LOCALAPPDATA%\SpeedIA\SpeedIA\config\restore.json` exists.
3. Stop with `Ctrl+C` (or wait for idle timeout) and confirm `restore.json` is deleted and the original Windows power plan is active.

### 3. Simulated Crash Recovery
1. With SpeedIA stopped, write an orphaned `restore.json` (`speedia.restore_journal.v1`) pointing to a dead PID (e.g., `999999`) and your original power scheme GUID (from `powercfg /getactivescheme`).
2. Run CLI recovery or open the SpeedIA desktop app:
   ```powershell
   .\target\debug\speedia-cli.exe system recover
   ```
   Confirm SpeedIA restores the original power plan via `powercfg /setactive`, removes `restore.json`, and displays a recovery notice (top alert banner in the desktop UI).

### 4. System Tray & Close-to-Tray
1. Open the desktop app (`cd ui; npm run tauri dev`) and verify the **SpeedIA** icon appears in the Windows notification area.
2. Start `llama-server` from the UI, then close the main window (`X`) — confirm the window hides while the server keeps running and the tray menu shows **Stop Engine** / **Detener motor**.
3. Use **Open Window** / **Abrir ventana** from the tray menu to restore the window, and **Quit SpeedIA** / **Salir de SpeedIA** to stop the server and restore Windows settings cleanly.

---

## Stage 4 — Parameters, Profiles, MVP & Packaging (`v0.1.0`)

### 1. Heuristic Profiles & CLI Execution
1. List built-in and saved profiles against a model:
   ```powershell
   .\target\debug\speedia-cli.exe profile list --model tests\fixtures\small_3b_q4_k_m.gguf
   ```
2. Inspect heuristic suggestions (Section 6.6) for all three goals:
   ```powershell
   .\target\debug\speedia-cli.exe profile suggest tests\fixtures\small_3b_q4_k_m.gguf --goal fast
   .\target\debug\speedia-cli.exe profile suggest tests\fixtures\small_3b_q4_k_m.gguf --goal long-context
   .\target\debug\speedia-cli.exe profile suggest tests\fixtures\small_3b_q4_k_m.gguf --goal lightweight
   ```
3. Preview a profile-based launch without executing:
   ```powershell
   .\target\debug\speedia-cli.exe run tests\fixtures\small_3b_q4_k_m.gguf --profile builtin:fast --dry-run
   ```
4. Export and re-import a profile JSON (verify local `model_path` is stripped on export):
   ```powershell
   .\target\debug\speedia-cli.exe profile export builtin:fast "$env:TEMP\speedia_fast.json" --model tests\fixtures\small_3b_q4_k_m.gguf
   .\target\debug\speedia-cli.exe profile import "$env:TEMP\speedia_fast.json"
   ```

### 2. Desktop UI (Simple Mode, Advanced Catalog, Tray Profile Switch)
1. Open the desktop app (`cd ui; npm run tauri dev`) — verify **Simple** mode opens by default.
2. Confirm engine readiness (or click **Check llama.cpp Releases** / **Accept Binary** if unaccepted).
3. Choose a `.gguf` model, select **Fast** / **Long Context** / **Lightweight**, and click **Launch** — confirm the **Generated Command** preview matches the running command (`Matches running command` / `Coincide con el comando activo`).
4. Switch to **Advanced** mode, modify a parameter from the catalog form, verify the **Changes vs Selected Profile** diff table updates, save a custom profile, and test **Export JSON** / **Import JSON**.
5. Right-click the Windows tray icon, open **Switch Profile** / **Cambiar perfil**, pick another profile, and verify the active profile updates in both the tray and UI (restarting the server if active).

### 3. Windows Packaging & Portable Mode
1. Build release installer(s), portable archive, and checksums:
   ```powershell
   powershell -ExecutionPolicy Bypass -File scripts\package-windows.ps1
   ```
2. Verify `dist\release\SHA256SUMS.txt` matches every generated artifact using `Get-FileHash`.
3. Extract `dist\release\SpeedIA-0.2.0-windows-x64-portable.zip` to a temporary folder, run `speedia.exe`, and confirm `./data/` is created beside the executable.

---

## Stage 5 — Autotuner (`llama-bench`)

### 1. Real Binary Probe & CLI Autotune
1. Confirm `llama-bench.exe` is present alongside your accepted `llama-server.exe` (e.g., under `%LOCALAPPDATA%\SpeedIA\SpeedIA\data\engines\llama.cpp\b13091-vulkan\`) and verify `--version` / `--help`:
   ```powershell
   & "$env:LOCALAPPDATA\SpeedIA\SpeedIA\data\engines\llama.cpp\b13091-vulkan\llama-bench.exe" --version
   ```
2. Run the autotuner with a real local `.gguf` model:
   ```powershell
   .\target\debug\speedia-cli.exe bench <path-to-model.gguf> --goal fast
   ```
   Verify step-by-step progress (`Baseline`, `Threads`, `GPU layers`, `Batch`, `Micro-batch`, `Flash Attention`), final measured `tok/s` vs heuristic baseline, the three generated profiles (`Fast`, `Long Context`, `Lightweight`), and estimated alternatives.
3. Repeat the exact same command immediately:
   ```powershell
   .\target\debug\speedia-cli.exe bench <path-to-model.gguf> --goal fast
   ```
   Verify it returns instantaneously with `(loaded from cache)` from `bench_cache.json`.
4. Test cancel & resume: start with `--no-cache`, press `Ctrl+C` after a couple of trials, confirm `tuner_checkpoint.json` is preserved, then re-run with `--resume` and verify it skips already-measured trials and completes cleanly.

### 2. Desktop UI (**Optimize**)
1. Launch the desktop app (`cd ui; npm run tauri dev`) in **Simple** mode.
2. Select a local `.gguf` model and target goal (`Fast`, `Long Context`, or `Lightweight`).
3. Click **Optimize** / **Optimizar**, watch the live progress bar and current candidate, and optionally test **Cancel** -> **Resume**.
4. Upon completion, confirm the plain-language speed result (`Your PC reaches ~N tokens/s with this model` / `Tu equipo da ~N tokens/s con este modelo`), measured tok/s badges on the three built-in profile cards, estimated alternatives, and instant cache hit when repeating.

---

## Stage 6 — Model Explorer & Live Telemetry

### 1. Model Folder Scan & Performance Labels (CLI)
1. Scan a folder containing local `.gguf` models (for example `C:\Modelos`):
   ```powershell
   .\target\debug\speedia-cli.exe models scan "C:\Modelos"
   ```
   Verify that each model reports its file size, quantization, parameter label, Dense vs. MoE active experts, context length, fit status (`Fits` / `FitsTight` / `DoesNotFit`), and a labeled performance value:
   - `[measured]` when a complete compatible entry exists in `bench_cache.json`.
   - `[partial X/Y]` when only a partial benchmark exists.
   - `~N tok/s [estimated]` when no compatible benchmark exists.
2. Verify JSON output for scripting/inspection:
   ```powershell
   .\target\debug\speedia-cli.exe models scan "C:\Modelos" --json
   ```
3. Confirm that `mmproj*.gguf` files, 0-byte `.gguf` files, symlinks/junctions, UNC paths, and corrupt `.gguf` files are skipped or surfaced as warnings without aborting the scan, and that multipart shards (`*-00001-of-00002.gguf`, etc.) appear as a single entry.

### 2. Hardware Telemetry Snapshot (CLI)
1. Capture an on-demand telemetry snapshot:
   ```powershell
   .\target\debug\speedia-cli.exe telemetry
   .\target\debug\speedia-cli.exe telemetry --json
   ```
   Confirm CPU, RAM, and best-effort GPU/temperature values appear, and any unavailable sensor (such as GPU temperature on non-NVIDIA hardware without admin privileges) explicitly displays `"unavailable"` with a clear reason.

### 3. Desktop UI (Model Explorer, Telemetry Panel, Idle Zero-Polling & Tray Tooltip)
1. Launch the desktop app (`cd ui; npm run tauri dev`).
2. In **Model Explorer** / **Explorador de modelos**:
   - Click **Add Folder** / **Añadir carpeta** (native folder picker), select `C:\Modelos`, and verify models appear with size, quantization, Dense/MoE badge, fit badge, and labeled performance (`Measured` / `Partial` / `[estimated]`).
   - Test search, fit/quantization/performance filters, sorting, **Select** / **Optimize** / **Launch**, and **Rescan** / **Remove**.
3. In **Live Telemetry** / **Telemetría en vivo**:
   - Confirm the panel starts collapsed (`Idle — no polling` / `En reposo — sin sondeo`) while the engine is stopped.
   - Expand **Show Telemetry** / **Mostrar telemetría** and confirm live CPU, RAM, GPU, and temperature cards update every ~1.5 s alongside the bounded 300-point chart, with explicit `"Not available on this device"` / `"No disponible en este equipo"` messages and reasons for unsupported sensors.
   - Start `llama-server` on a local model, send a prompt to `http://127.0.0.1:8080/completion`, and confirm live generation/prompt `tok/s` appear in both the panel and the system tray tooltip (truncated <= 120 chars, updated at most every 5 s, disappearing once the engine stops).
   - Collapse the telemetry panel and stop the engine to return to zero background polling.

---

## Stage 7 — Experience, First-Run Wizard, Local Web Panel & `v0.2.0` Release

### 1. First-Run Wizard & Unified Simple Mode
1. Launch SpeedIA in a clean portable data directory (copy `speedia.exe` + empty `portable.flag` into a temp folder) or click **Setup Guide** / **Asistente** in the top header.
2. Walk through the 3-step wizard:
   - Step 1: Verify CPU, RAM, GPU, and power state display in plain language.
   - Step 2: Check `llama.cpp` releases (confirm SHA-256 and explicit acceptance checkbox) or browse an existing `llama-server.exe`.
   - Step 3: Add a local `.gguf` model folder using the native folder picker and click **Start Using SpeedIA**.
3. Confirm **Simple Mode** presents the complete unified flow without needing Advanced Mode:
   - Step 1 shows the embedded Model Explorer, single-file fallback, memory-fit badge, and ordered actionable alternatives if a model is tight or does not fit.
   - Step 2 lets you choose **Fast** / **Long Context** / **Lightweight** and run **Optimize** with plain-language `tok/s` results (stating Measured vs. Estimated and comparison vs. `llama.cpp` defaults).
   - Step 3 launches `llama-server`, verifies the **Generated Command** matches the running process, and displays the **Open Chat UI** (`http://127.0.0.1:<port>`) link alongside **Copy URL**.
4. Test keyboard navigation (`Tab`, arrow keys on the profile radio group, `Escape` on the wizard) and verify tooltips on every parameter in **Advanced Mode** (both hover and keyboard focus).

### 2. Hardened Local Web Panel (`127.0.0.1`) in a Real Browser
1. Confirm **Local Web Panel (127.0.0.1)** is **Off** by default.
2. Toggle **Enable local web panel on 127.0.0.1** on (with automatic or fixed port) and note the displayed listening address `127.0.0.1:<port>` and header badge.
3. Click **Copy URL** and open `http://127.0.0.1:<port>/?t=<token>` in a real desktop browser (Edge, Chrome, or Firefox):
   - Confirm immediate redirect to `http://127.0.0.1:<port>/` with `?t=` removed from the address bar.
   - Confirm the page renders engine status, opaque model/profile dropdowns (zero local filesystem paths), live SSE telemetry updates, and recent logs.
   - Confirm desktop-only admin features (engine downloads, folder management, profile import/export, autotuner, Windows safety settings) are absent.
   - Start and stop the engine from the web panel and open the **Open Chat UI** link while running.
4. Click **Rotate Token** in the desktop app and refresh the browser tab: confirm the previous session is immediately invalidated (`Web panel session expired`).
5. Disable the Local Web Panel (or quit SpeedIA) and confirm the local port closes cleanly and telemetry returns to zero background polling.

### 3. Parameter Glossary & `v0.2.0` Packaging
1. Verify `docs/PARAMETERS.md` matches `cargo run -q -p speedia-cli -- catalog --markdown` (also checked automatically by `cargo test -p speedia-core`).
2. Run `powershell -ExecutionPolicy Bypass -File scripts\package-windows.ps1` and verify `dist\release\` contains the `0.2.0` NSIS installer, MSI installer, portable ZIP, and valid `SHA256SUMS.txt`.

---

## Stage 8 — Multiplatform (Linux & macOS) and Ollama Engine

### 1. Ollama Engine (CLI & Desktop UI — Windows, Linux, macOS)
1. Verify local Ollama detection and model discovery without starting the server:
   ```powershell
   .\target\debug\speedia-cli.exe engine list
   .\target\debug\speedia-cli.exe engine probe --engine ollama
   .\target\debug\speedia-cli.exe engine probe --engine ollama --json
   ```
   Confirm SpeedIA reports the installed `ollama` binary path, parsed version, loopback endpoint (`127.0.0.1:11434`), and locally pulled Ollama models (via `/api/tags` if already running or offline manifest scan otherwise).
2. Preview Ollama environment variables and verify strict loopback enforcement:
   ```powershell
   .\target\debug\speedia-cli.exe run --engine ollama qwen2.5:3b --port 11435 --ctx 8192 --flash-attn on --kv-type q8-0 --mlock --dry-run
   ```
   Confirm `OLLAMA_HOST=127.0.0.1:11435`, `OLLAMA_CONTEXT_LENGTH=8192`, `OLLAMA_FLASH_ATTENTION=1`, `OLLAMA_KV_CACHE_TYPE=q8_0`, `OLLAMA_NO_CLOUD=1`, and an omitted-flag warning for `--mlock`. Confirm `--host 0.0.0.0` is rejected.
3. Launch Ollama through SpeedIA on a free loopback port (e.g. `11435`):
   - In the desktop UI (`cd ui; npm run tauri dev`), switch the backend toggle from **llama.cpp** to **Ollama** in Simple Mode or Engine settings.
   - Verify the Ollama status badge, local model dropdown, loopback port input, and `OLLAMA_*` command preview update live.
   - Click **Launch**, confirm status turns **Running** (`http://127.0.0.1:11435`), verify `GET http://127.0.0.1:11435/api/version` responds HTTP 200, and click **Stop** to verify the model unloads cleanly (`keep_alive: 0`) and the port closes.

### 2. Native Linux Verification Checklist (Experimental Source Build — Ubuntu / Fedora / Arch)
1. Run `cargo test --workspace` and `cargo run -p speedia-cli -- detect`:
   - Confirm CPU, RAM, AC/battery (`/sys/class/power_supply`), GPU (`/sys/class/drm` + optional `libnvidia-ml.so.1` or `llama.cpp --list-devices`), and `speedia-cli telemetry` thermal zones (`/sys/class/thermal`).
2. Run `speedia-cli system status`:
   - If `powerprofilesctl` is installed (`power-profiles-daemon`), verify active profile (`balanced` / `power-saver` / `performance`) is listed without invoking `sudo`.
   - Launch an engine with `--priority above-normal` and verify `restore.json` journals the original profile/priority and restores both cleanly on stop/Ctrl+C.
3. Verify Unix process containment (`setpgid` + `PR_SET_PDEATHSIG`): kill `speedia-cli` with `SIGKILL` (`kill -9`) while the engine is running and confirm the child engine process exits promptly without becoming an orphan.
4. Package locally with `bash ./scripts/package-linux.sh` and verify `.AppImage`, `.deb`, `-portable.tar.gz` (with `portable.flag` and `THIRD_PARTY_LICENSES.txt`), and `SHA256SUMS-linux.txt`.

### 3. Native macOS Verification Checklist (Experimental Source Build — Apple Silicon & Intel)
1. Run `cargo test --workspace` and `cargo run -p speedia-cli -- detect`:
   - Confirm CPU, RAM (`system_profiler SPMemoryDataType -json` unified memory / DIMMs), GPU (`system_profiler SPDisplaysDataType -json` Metal / Apple Silicon), and AC/battery (`pmset -g batt`).
2. Run `speedia-cli system status`:
   - Confirm power-plan switching cleanly reports unsupported without ever prompting for `sudo`, while process priority (`nice`) defaults to `Normal` without privileges (Decision D44) and `restore.json` works cleanly.
3. Launch the desktop app (`cd ui && npm run tauri dev`), verify system tray + both `llama.cpp` (Metal) and `Ollama` engines start and stop cleanly on `127.0.0.1`. *(Note Decision D43: macOS lacks `PR_SET_PDEATHSIG`, so force-killing SpeedIA with `SIGKILL` cannot guarantee stopping child engines.)*
4. Package locally with `bash ./scripts/package-macos.sh` and verify `.dmg`, `-app.tar.gz` (with `THIRD_PARTY_LICENSES.txt` and Gatekeeper notice), and `SHA256SUMS-macos.txt`.
