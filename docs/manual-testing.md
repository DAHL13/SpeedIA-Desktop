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
