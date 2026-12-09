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
2. Download and accept a backend build (for example `vulkan` or `cpu`):
   ```powershell
   .\target\debug\speedia-cli.exe engine download --backend vulkan --accept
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
3. Extract `dist\release\SpeedIA-0.1.0-windows-x64-portable.zip` to a temporary folder, run `speedia.exe`, and confirm `./data/` is created beside the executable.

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
