# SpeedIA — Frequently Asked Questions (FAQ)

---

## Performance, Benchmarks & Measurements

### Why didn't SpeedIA speed up my model?

Because **SpeedIA measures honestly and never fakes gains**. On some model/hardware combinations, `llama.cpp`'s built-in defaults are already at or near the hardware limit (usually RAM or VRAM bandwidth).

For example, in our real Windows 11 tests on an AMD Ryzen 5 7530U laptop (32 GiB DDR4-3200 dual-channel, Radeon integrated GPU via Vulkan):

- On **`Llama-3.2-3B-Instruct-Q4_K_M`**, `llama.cpp` defaults already delivered `19.75 tok/s` generation and `126.19 tok/s` prompt processing. SpeedIA measured `20.39 tok/s` (`+3.24%`) and `126.48 tok/s` (`+0.23%`)—both within the 5% measurement noise threshold. SpeedIA explicitly tells you when `llama.cpp` defaults are already optimal.
- On **`gpt-oss-20b-MXFP4`** (a 20B Mixture-of-Experts model), `llama.cpp` defaulted to offloading layers to the shared-memory integrated GPU (`-ngl -1`). SpeedIA's autotuner discovered that CPU-only execution (`-ngl 0`) improved generation by **`+8.95%`** (`12.40 → 13.51 tok/s`, trading `-6.85%` on prompt reading) while safely capping server context to `8192` tokens instead of allocating the full trained context.

Even when speed is identical to defaults, SpeedIA still helps by verifying memory fit before launch, picking safe context limits, finding non-obvious offload settings, keeping reproducible profiles, and showing the exact command line.

### How do power saving, battery mode, and Modern Standby affect measurements?

Power limits and thermal throttling strongly affect CPU/iGPU clocks and RAM bandwidth:

- **Separate AC vs. Battery cache keys:** `bench_cache.json` includes your power state (`ac` or `battery`). A benchmark measured while plugged in will not silently be treated as valid for battery mode (and vice versa). In the Model Explorer, entries measured under a different power state are labeled explicitly (*Measured on AC power* / *Measured on battery*).
- **Thermal throttling detection:** During benchmark repetitions, if generation speed drops by more than `10%` across runs, SpeedIA flags a thermal/power throttling warning so you know sustained performance may dip under long loads.
- **Windows Modern Standby laptops:** Many modern laptops only expose the **Balanced** power scheme (`381b4222-...`) and do not include a **High Performance** scheme. SpeedIA checks for High Performance safely, reports that it is absent without creating or modifying OS schemes, and never touches power plans while on battery unless you explicitly opt in.
- **Best measurement practice:** Plug into AC power, close browsers and heavy background apps, and wait a couple of minutes after heavy workloads so the CPU/GPU is cool before clicking **Optimize**.

### What is the difference between **Measured**, **Partial**, and **Estimated** speeds?

- **Measured:** Real `tokens/s` recorded by `llama-bench` on your exact hardware, engine version, backend, and power state.
- **Partial (`X/Y`):** Best measured configuration recorded so far when an optimization run stopped early (cancelled or hit its time budget).
- **Estimated (`~N tok/s`):** Indicative RAM-bandwidth projection (calibrated on one reference DDR4-3200 device) shown for models that have not been benchmarked yet, or for derived profiles (`Long Context` / `Lightweight`) that were not individually re-benchmarked. Always labeled clearly as estimated.
- **Cannot estimate:** Shown when RAM bandwidth cannot be read, MoE active experts are missing, or a dedicated GPU is used (run **Optimize** to measure real VRAM speed).

### How do Ollama chat, parameter notices, and memory estimates work?

- **No "Open Chat UI" button with Ollama:** Ollama's root URL (`http://127.0.0.1:<port>`) returns a status string rather than a chat web app. When Ollama is running, SpeedIA offers **Copy API URL** and shows the terminal command to chat (`ollama run <model>`, prefixed with `OLLAMA_HOST=127.0.0.1:<port>` when using a non-default port).
- **Omitted parameters with Ollama:** SpeedIA labels parameters that Ollama does not expose via environment variables with the neutral reason *Ollama does not support this parameter directly* (`not_supported_by_ollama`)—it does not mean anything is wrong with your installation or `llama.cpp`.
- **Size estimates for Ollama models:** Because Ollama local manifests do not carry full GGUF KV metadata, memory checks are labeled explicitly as **Size estimate** (*Fits*, *Tight*, or *May not fit*). If model file size or available RAM is unavailable, SpeedIA reports **Cannot determine** and never claims the model fits.
- **Recommended size guidance when you have no models:** Computed deterministically from your current free RAM (and dedicated GPU VRAM if present) using the planner's OS reserve, KV cache, and buffer rules. It is indicative only—available memory changes as you open or close apps—and dedicated GPU systems never display estimated speeds.

---

## Autotune Cache, Partial Results & `--resume`

### What happens if I cancel Optimize or hit the time budget?

SpeedIA saves two things atomically:

1. **A resumable checkpoint (`tuner_checkpoint.json`):** Stores completed trials and the exact options used (`goal`, time budget, KV quality option, extended thermal option, engine binary, and backend).
2. **A partial cache entry in `bench_cache.json` (`complete: false`):** Stores the best measured configuration found so far along with `steps_done` / `steps_total`.
   - A partial result **never** overwrites an existing complete cache entry for the same model and hardware.
   - When you launch or inspect profiles, SpeedIA shows a notice (*Partial autotune result (X of Y steps)*) and lets you resume.

### How do I resume a partial optimization?

- **In the desktop app:** Click **Resume (N trials saved)** inside the **Automatic Optimization** card. Tuning options stay locked to match the saved checkpoint; if you want to change options and start fresh, click **Discard Checkpoint** and confirm.
- **In the CLI:**
  ```powershell
  speedia-cli bench C:\Models\my-model.gguf --goal fast --resume
  ```
  If you want a longer window for a large model, pass `--budget-secs 1200` (or increase the time budget in the UI options before starting).

### Why did SpeedIA automatically extend the default time budget?

After the first benchmark trial finishes, SpeedIA estimates total tuning time (`remaining steps × trial duration`). If you did not set an explicit time budget, SpeedIA automatically adapts the default budget between `600s` (10 min) and `1800s` (30 min) so large models have a realistic chance to complete. Explicit `--budget-secs` values or user-edited UI budgets are always respected.

### How do I share my benchmark report or import one from another PC?

- **Exporting/sharing:** After a **completed** Optimize run (partial runs must be finished with `--resume` first), click **Share bench report** (*Compartir reporte de bench*) in **SpeedIA Desktop** or run `speedia-cli bench-report export <model.gguf> --out report.json`. SpeedIA never uploads anything automatically: you review the exact `speedia.bench_report.v1` JSON (strict 8 KiB cap, zero local paths, usernames, hostnames, emails, or IP addresses), copy or save it, and optionally paste it into the GitHub **Benchmark Report** issue form (`https://github.com/DAHL13/SpeedIA-Desktop/issues/new?template=bench_report.yml`), where a zero-dependency CI check validates it and posts a summary table.
- **Importing as a seed:** In Desktop **Tuner** options (not exposed in the Local Web Panel per Decision D22) click **Import report (.json)**, or run `speedia-cli bench <model.gguf> --from-report report.json`. SpeedIA validates the JSON, safely clamps parameters to your local hardware, model, and `llama.cpp` flags, and always runs `llama-bench` locally before updating profiles or `bench_cache.json`.

---

## Safety, Privacy & Troubleshooting

### Why do Windows SmartScreen (or macOS Gatekeeper on source builds) warn about an "Unknown publisher"?

SpeedIA's community releases are not signed with a paid commercial Authenticode certificate (and locally built macOS bundles are not notarized). Always verify downloaded archives against `SHA256SUMS.txt` on the official GitHub Releases page, or compile directly from source.

### Does SpeedIA send any data or prompts over the internet?

No. SpeedIA has **zero telemetry**. External network access occurs only when you explicitly click **Check Releases / Download** (`ggml-org/llama.cpp` over HTTPS with SHA-256 verification). Managed `llama-server`, `Ollama` (with `OLLAMA_NO_CLOUD=1` and inherited `OLLAMA_*` stripped except validated `OLLAMA_MODELS`), and the optional Local Web Panel bind strictly to `127.0.0.1`, and local HTTP checks (`/health`, `/slots`, `/metrics`, Ollama `/api/*`) never leave loopback.

### Why does Live Telemetry say "Not available on this device" for GPU temperature or VRAM?

SpeedIA runs without administrator privileges and refuses to install kernel drivers:
- **Windows:** NVIDIA GPUs expose utilization, VRAM, and temperature via user-mode `nvml.dll` loaded strictly from `System32`. Non-NVIDIA GPUs (AMD/Intel) expose utilization and dedicated VRAM via standard PDH performance counters when supported, while GPU temperature is typically unavailable without elevated vendor drivers. System thermal zone readings come from ACPI counters (filtering out dummy `>= 100 °C` values) and are labeled as system thermal zones rather than CPU/GPU die sensors.
- **Linux & macOS (experimental, built from source):** Linux reads `/sys/class/drm`, optional `libnvidia-ml.so.1`, and `/sys/class/thermal` without `sudo`; macOS uses `system_profiler` and `pmset` without `sudo`. Unavailable sensors always report explicit reasons.

### What happens if `--mlock` fails?

On Windows, locked working-set memory (`SeLockMemoryPrivilege`) is restricted for standard accounts; on Unix systems, `RLIMIT_MEMLOCK` limits may apply. If `llama-server` fails because of `--mlock`, SpeedIA detects the failure, automatically retries without `--mlock`, and surfaces a localized warning (`mlock_fallback`) so your model still starts.

### What if SpeedIA crashes while a power plan or process priority is active?

Before changing the power plan (`powercfg` on Windows, `powerprofilesctl` on Linux; safely skipped without `sudo` on macOS) or engine process priority (`Normal` by default without privileges on Linux/macOS per Decision D44), SpeedIA writes the original state atomically to `restore.json` (using a locked journal with PID + process identity verification). On normal stop, exit, or the next launch after a crash, SpeedIA automatically restores your original OS settings and removes `restore.json`. *(macOS caveat — Decision D43: because macOS lacks `PR_SET_PDEATHSIG`, a force-killed SpeedIA process cannot guarantee stopping the child engine process.)*
