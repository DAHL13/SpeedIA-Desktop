# SpeedIA — Progreso

Este archivo es la memoria del proyecto entre conversaciones. Léelo al empezar tu etapa y actualízalo al terminar.

## Estado de las etapas

| Etapa | Estado |
| --- | --- |
| 0 — Base del repositorio | Completada |
| 1 — Hardware, GGUF y planificador de memoria | Completada |
| 2 — Gestión del motor | Completada |
| 3 — Integración con Windows y seguridad | Completada |
| 4 — Parámetros, perfiles y MVP (release v0.1.0) | Completada |
| 5 — Autoajuste | Completada |
| 6 — Explorador de modelos y telemetría | Pendiente |
| 7 — Experiencia, panel web y documentación (release v0.2.0) | Pendiente |
| 8 — Multiplataforma y Ollama | Pendiente |
| 9 — Comunidad (posterior) | Pendiente |

Estados posibles: Pendiente · En curso · Completada.

## Última etapa completada

Etapa 5 — Autoajuste (2026-12-09).

## Cómo compilar, ejecutar y probar

En Windows PowerShell (con `%USERPROFILE%\.cargo\bin` en `PATH` y Microsoft C++ Build Tools instalado):

1. **Interfaz (`ui/`):**
   ```powershell
   cd ui
   npm ci
   npm run typecheck
   npm run test
   npm run build
   cd ..
   ```
2. **Workspace de Rust (requiere que `ui/dist` exista antes para `tauri::generate_context!()`):**
   ```powershell
   cargo fmt --all -- --check
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   cargo build --workspace
   ```
3. **Ejecución:**
   - CLI de desarrollo:
     - `cargo run -p speedia-cli -- info`
     - `cargo run -p speedia-cli -- detect` (o `--json`, `--engine-bin <ruta>`)
     - `cargo run -p speedia-cli -- plan <modelo.gguf>` (acepta `--ctx`, `--kv-type f16|q8-0|q4-0`, `--json`, `--engine-bin`, `--compare-log`)
     - `cargo run -p speedia-cli -- engine {list|releases|download --backend vulkan|accept <id>|probe}`
     - `cargo run -p speedia-cli -- run <modelo.gguf>` (acepta `--profile <id>`, `--port`, `--ctx`, `--ngl`, `--flash-attn`, `--idle-timeout`, `--auto-restart`, `--priority normal|above-normal|high`, `--no-power-plan`, `--system-dry-run`, `--dry-run`, etc.)
     - `cargo run -p speedia-cli -- system {status|recover}` (acepta `--dry-run`, `--json`)
     - `cargo run -p speedia-cli -- profile {list|suggest|use|export|import}`
     - `cargo run -p speedia-cli -- bench <modelo.gguf>` (acepta `--goal fast|long-context|lightweight`, `--bench-bin <ruta>`, `--budget-secs <N>`, `--allow-kv-quality-loss`, `--no-cache`, `--resume`, `--extended-thermal`, `--repetitions`, `--n-prompt`, `--n-gen`, `--json`)
   - App de escritorio Tauri (desarrollo): `cd ui; npm run tauri dev`
   - Empaquetado Windows (instaladores NSIS/MSI, `.zip` portable y `SHA256SUMS.txt`): `powershell -ExecutionPolicy Bypass -File scripts/package-windows.ps1`

## Verificaciones reales

### Etapa 0
- **Toolchain Windows:** Rust `1.100.1` (`rustc 1.100.1`, `cargo 1.100.1`, `rustfmt 1.11.0-stable`, `clippy 0.1.100`), `edition = "2024"`, `resolver = "3"`. Node.js `v26.13.1`, npm `11.20.0`, Edge WebView2 Runtime `158.0.4370.61`.
- **MSVC Build Tools:** El bootstrapper legado (`aka.ms/vs/17/release/vs_BuildTools.exe`) falló con error de versión mínima del instalador (`3.14` vs `4.12`); el bootstrapper vigente es `https://aka.ms/vs/stable/vs_BuildTools.exe` (Visual Studio Build Tools 18 en `C:\Program Files (x86)\Microsoft Visual Studio\18\BuildTools`).
- **Crates verificados en `Cargo.lock`:** `tauri 2.13.0`, `tauri-build 2.8.0`, `serde 1.0.230`, `serde_json 1.0.157`, `thiserror 2.0.21`, `tracing 0.1.44`, `tracing-subscriber 0.3.23`, `clap 4.6.10`.
- **Paquetes UI verificados:** `react 19.3.1`, `react-dom 19.3.1`, `typescript 7.0.2`, `vite 8.4.2`, `@vitejs/plugin-react 6.3.1`, `@tauri-apps/api 2.13.0`, `@tauri-apps/cli 2.13.0`, `i18next 27.2.11`, `react-i18next 18.0.3`, `vitest 5.1.2`.
- **Tauri 2:**
  - `tauri::generate_context!()` valida `frontendDist` (`../ui/dist`) en tiempo de compilación; en CI hay que compilar `ui` antes de ejecutar `cargo clippy` / `cargo test` / `cargo check` del workspace.
  - `[lib]` en `src-tauri/Cargo.toml` se nombró `speedia_app_lib` para evitar colisión de `.lib`/`.pdb` en Windows con el binario `speedia`.
  - El binario debug `target\debug\speedia.exe` usa `devUrl` (`http://127.0.0.1:1420`), mientras que `npm run tauri dev` levanta Vite y Tauri juntos; verificado en Windows con ventana visible `SpeedIA — Local AI Tuner & Launcher` (`Responding=True`).
- **GitHub Actions:** `actions/checkout@v7`, `actions/setup-node@v7` (`node-version: "24"`), `dtolnay/rust-toolchain@stable`, `Swatinem/rust-cache@v2`.
- **Resultados locales verificados:** `npm run typecheck`, `npm run test` (2/2), `npm run build`, `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (10/10 en 5 crates), `cargo build --workspace` y lanzamiento de ventana Tauri en Windows en verde.

### Etapa 1
- **Crates y paquetes añadidos/verificados:** `sha2 0.11.3`, `sysinfo 0.40.5` (`default-features = false, features = ["system"]`), `wmi 0.18.4` (`default-features = false`, solo Windows), `windows 0.62.2` (solo Windows: `Win32_Foundation`, `Win32_System_Power`, `Win32_Graphics_Dxgi`), `tauri-plugin-dialog 2.9.0` y `@tauri-apps/plugin-dialog 2.9.0`.
- **Diferencias de API verificadas en crates:**
  - `sysinfo 0.40.5`: `System::new_with_specifics(...)`, `System::physical_core_count()`, `System::long_os_version()`, `System::os_version()` y `System::name()` devuelven `Result<_, sysinfo::Error>` en lugar de `Option`/`Self`.
  - `wmi 0.18.4`: `WMIConnection::new()` no toma argumentos (inicializa COM internamente con `CoIncrementMTAUsage`); en `speedia-platform` se ejecuta en un `std::thread::spawn` dedicado para aislar el apartamento COM frente al hilo UI de WebView2.
  - `llama.cpp`: no había binarios (`llama-cli`, `llama-server`, `llama-bench`, `llama-fit-params`) instalados en el equipo durante la Etapa 1; `speedia-engine::probe` implementa la detección previa de `--list-devices` y `--fit` vía `--help` más búsqueda de `llama-fit-params`, quedando lista la validación en vivo con modelo real para la Etapa 2.
- **Fixtures GGUF creados en `tests/fixtures/`:** `small_3b_q4_k_m.gguf` (393 B), `large_70b_q4_k_m.gguf` (394 B), `moe_mixtral_8x7b_q4_k_m.gguf` (462 B) y `gemma_sliding_q8_0.gguf` (636 B, incluye `tokenizer.ggml.tokens` para probar el salto de arreglos sin asignaciones).
- **Verificación en el equipo del usuario (`speedia-cli detect`):**
  - CPU: `AMD Ryzen 5 7530U with Radeon Graphics` (`x86_64`), `6 physical / 12 logical`, SIMD `sse4.2, avx, avx2, fma, f16c`.
  - RAM: `29.84 GiB total | 16.15 GiB available`, `2` módulos `DDR4`, `3200 MT/s`, `2` canales (`P0 CHANNEL A` / `P0 CHANNEL B`).
  - GPU: `AMD Radeon (TM) Graphics (Integrated)`, `VRAM: 1.98 GiB`, `Shared: 14.92 GiB` vía DXGI (backend/VRAM libre marcados como `Unknown` con motivo cuando no hay binario de `llama.cpp`).
  - SO y energía: `Windows 11 Pro` (`11 (26300)`), `AC power`.
- **Verificación CLI `plan` sobre fixtures:** `small_3b_q4_k_m.gguf` (`FITS`, ctx máx `85699`), `large_70b_q4_k_m.gguf --ctx 131072` (`DOES NOT FIT`, ctx máx `30203`, alternativas ordenadas), `moe_mixtral_8x7b_q4_k_m.gguf --json` (JSON válido con `suggested_cpu_moe: true` y alternativa `moe_expert_offload`).
- **Resultados locales verificados:**
  - `ui/`: `npm run typecheck` (0 errores), `npm run test` (5/5 en 2 archivos: `format.test.ts` 3, `i18n/index.test.ts` 2), `npm run build` limpio.
  - Rust: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (33/33: `speedia-core` 19 unit + 2 fixtures, `speedia-platform` 4, `speedia-engine` 4, `speedia-cli` 1, `speedia-app` 3) y `cargo build --workspace` en verde.

### Etapa 2
- **Crates añadidos/verificados en `Cargo.lock`:** `directories 6.0.0`, `reqwest 0.13.5` (`default-features = false`, `rustls-no-provider` + `rustls 0.23.48` con backend `ring` para compilar en Windows/Linux/macOS sin `cmake`/`nasm`), `zip 9.9.0` (`deflate`), `flate2 1.1.11`, `tar 0.4.46`, `tokio 1.54.1` (con `signal`), `windows 0.62.2` (`Win32_System_JobObjects`, `Win32_System_Threading`, `Win32_Security`).
- **Hallazgos verificados en vivo contra `ggml-org/llama.cpp` (`b13091`):**
  - `/releases/latest` (`v1.1.1`) contiene únicamente `nightly-tag.txt`; los binarios reales se publican en `/releases?per_page=15` (p. ej. `b13091`, marcado `prerelease: true`, con `digest: "sha256:..."` por asset). Además existen assets `cudart-llama-*` (librerías CUDA compañeras) y `openvino-*` que se clasifican dinámicamente sin confundirlos con el binario CPU.
  - En `llama-server.exe` `b13091`: `--version` devuelve `version: 1.1.1-dev (build 13091, commit 7c02357ab)`; `--help` expone 425 flags incluyendo `-fa, --flash-attn [on|off|auto]` (modo valor, no booleano), `-ngl, --gpu-layers, --n-gpu-layers`, `-cmoe, --cpu-moe`, `-ncmoe, --n-cpu-moe` y **reemplaza `--no-mmap` / `--mlock` por `-lm, --load-mode [auto|none|mmap|mlock|mmap+mlock]`**. `build_command` se adaptó para emitir `-lm` automáticamente cuando `--no-mmap`/`--mlock` no existen en el `--help` del binario.
  - `--list-devices` reportó `Vulkan0: AMD Radeon (TM) Graphics (VRAM: 16.67 GiB)` y `speedia-cli detect` lo fusionó con DXGI (`Backend: vulkan`, `--fit=true`, `llama-fit-params.exe` detectado).
- **Prueba de aceptación en vivo con modelo real (`stories15M-q4_0.gguf`, 19,077,344 B):**
  - Descarga verificada (HTTPS, tamaño y SHA-256 `c47ca17d...`) de `llama-b13091-bin-win-vulkan-x64.zip`.
  - Inicio en `127.0.0.1:18080`, `GET /health` -> `{"status":"ok"}` HTTP 200, `POST /completion` -> generación real (`63.82 tokens/s`), descarga limpia por inactividad (`--idle-timeout 5`, puerto `18080` cerrado).
  - Force-kill de `speedia-cli.exe` (`PID 26272`) con `Stop-Process -Force`: el Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) terminó inmediatamente al proceso hijo `llama-server.exe` (`PID 10164`) y cerró el puerto `18081` en <500 ms.
- **Resultados locales verificados (Etapa 2):**
  - `ui/`: `npm run typecheck`, `npm run test` (5/5), `npm run build` en verde.
  - Rust: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (54/54: `speedia-core` 28 unit + 2 fixtures, `speedia-engine` 11 unit + 4 ciclo de vida, `speedia-platform` 4, `speedia-cli` 1, `speedia-app` 4) y `cargo build --workspace` en verde.

### Etapa 3
- **Crates y features verificados en `Cargo.lock`:** `tauri 2.13.0` con feature `"tray-icon"` (`tray-icon 0.27.0`), `windows 0.62.2` añadiendo `Win32_System_Threading` (`OpenProcess`, `SetPriorityClass`, `GetPriorityClass`, `GetExitCodeProcess`, `ABOVE_NORMAL_PRIORITY_CLASS`, `HIGH_PRIORITY_CLASS`, `NORMAL_PRIORITY_CLASS`, `STILL_ACTIVE`, `ERROR_ACCESS_DENIED`).
- **Hallazgos reales verificados en Windows 11 (host Modern Standby en español):**
  - `powercfg /getactivescheme` y `powercfg /list` devuelven salida en UTF-8 con etiquetas localizadas (`GUID de plan de energía: 381b4222-f694-41f0-9685-ff5bb260df2e  (Equilibrado) *`). El parser `parse_powercfg_line` extrae GUIDs de 36 caracteres independientemente del idioma del SO.
  - El equipo solo tiene el plan `Equilibrado` (sin `Alto rendimiento`); `select_high_performance_plan_id` devuelve `None` sin mutar planes del SO y `SystemGuard` emite `SafetyWarningCode::PowerPlanMissing`.
  - **Prioridad en vivo:** `speedia-cli run --priority high --idle-timeout 3` sobre `fake_llama_server.exe` elevó el proceso hijo a `PriorityClass=High` (`BasePriority=13`), creó `restore.json` (`speedia.restore_journal.v1`) mientras corría y lo eliminó limpiamente al descargarse por inactividad.
  - **Recuperación tras crash simulado:** Con `restore.json` huérfano en `%LOCALAPPDATA%\SpeedIA\SpeedIA\config\restore.json` (`engine_pid: 999999`), `speedia-cli system recover` restauró `Equilibrado` (`381b4222-f694-41f0-9685-ff5bb260df2e`) y eliminó `restore.json`.
  - **App Tauri con bandeja:** `target\debug\speedia.exe` con `tray-icon` abrió la ventana `SpeedIA — Local AI Tuner & Launcher` (`Responding=True`) y salió limpiamente al enviar `WM_CLOSE` a su HWND principal (`ExitedCleanly=True`); nota técnica: `tray-icon` crea HWNDs auxiliares ocultos (p. ej. `Tooltip`), por lo que la automatización de pruebas debe localizar la ventana visible por título en lugar de `Process.MainWindowHandle`.
- **Resultados locales verificados (Etapa 3):**
  - `ui/`: `npm run typecheck` (0 errores), `npm run test` (5/5 incluyendo paridad `en`/`es`), `npm run build` limpio.
  - Rust: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (76/76: `speedia-core` 32 unit + 2 fixtures, `speedia-platform` 14, `speedia-engine` 12 unit + 9 ciclo de vida, `speedia-cli` 1, `speedia-app` 6) y `cargo build --workspace` en verde.

### Etapa 4
- **Catálogo de parámetros y heurísticas (5.4 y 6.6):**
  - `crates/speedia-core/data/param_catalog.json` (`speedia.param_catalog.v1`, 17 entradas: 15 visibles en modo Avanzado + `model_path` y `load_mode`) verificado contra `llama-server.exe b13091 --help`.
  - `speedia-cli profile list --model tests/fixtures/small_3b_q4_k_m.gguf`, `profile suggest --goal fast|long-context|lightweight`, `run --profile builtin:fast --dry-run` (generó `-fa on -lm mlock` adaptado a `b13091-vulkan`) y `profile export` (confirmado `"model_path": ""` sanitizado) verificados en vivo.
- **Empaquetado Windows (`scripts/package-windows.ps1`) y verificación portable:**
  - `npx tauri build` requiere ejecutarse desde la raíz del repositorio (`$RepoRoot`, donde `src-tauri/tauri.conf.json` está en un subdirectorio) y no desde `ui/`.
  - Generados en `dist/release/`: `SpeedIA-0.1.0-windows-x64-setup.exe` (NSIS, 4,402,653 B, SHA-256 `28c2e158103ee8a2c8b0b66baf723418ed5c5b3d01c88a8def6ee59f249f7d2b`), `SpeedIA-0.1.0-windows-x64.msi` (WiX, 6,389,760 B, SHA-256 `fdaed155a9e2589a852f453909d727f35c5c228bf0b94e72f9cd098eff26b2c0`), `SpeedIA-0.1.0-windows-x64-portable.zip` (6,079,811 B, SHA-256 `e06887f27cc1faee255d9c823403c6401529142f164e820e91006dd124f32ed5`) y `SHA256SUMS.txt`.
  - Prueba en vivo del `.zip` portable en carpeta temporal: ventana visible `SpeedIA — Local AI Tuner & Launcher` (`Responding=True`) y cierre limpio vía `WM_CLOSE` (`ExitedCleanly=True`).
- **GitHub Actions y Release `v0.1.0`:**
  - Workflow `Release` (`48373443177` sobre tag `v0.1.0`) completado en verde: publicó `https://github.com/DAHL13/SpeedIA-local-AI-tuner-launcher/releases/tag/v0.1.0` con `SpeedIA-0.1.0-windows-x64-setup.exe`, `SpeedIA-0.1.0-windows-x64.msi`, `SpeedIA-0.1.0-windows-x64-portable.zip`, `SHA256SUMS.txt`, notas de versión y aviso SmartScreen.
  - Workflow `CI` (`48373428492` sobre `main`): en verde `Rust Format`, `UI Typecheck, Test & Build`, `Rust (windows-latest)` y `Rust (ubuntu-latest)` (resuelto `clippy::drop-non-drop` en `ProcessJobGuard`); `Rust (macos-latest)` falló por indisponibilidad temporal de runner macOS en GitHub Actions (`The job was not acquired by Runner of type hosted even after multiple attempts`).
- **Resultados locales verificados (Etapa 4):**
  - `ui/`: `npm run typecheck` (0 errores), `npm run test` (7/7: `format.test.ts` 3, `profiles.test.ts` 2, `i18n/index.test.ts` 2), `npm run build` limpio.
  - Rust: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (85/85: `speedia-core` 40 unit + 2 fixtures, `speedia-platform` 14, `speedia-engine` 12 unit + 9 ciclo de vida, `speedia-cli` 1, `speedia-app` 7) y `cargo build --workspace` en verde.

### Etapa 5
- **Verificación real sobre `llama-bench.exe` (`b13091-vulkan`):**
  - `--version`: `version: 1.1.1-dev (build 13091, commit 7c02357ab)` (idéntica a `llama-server.exe`), `--help`: expone `-o json`, `-r`, `-p`, `-n`, `-d`, `-b`, `-ub`, `-ctk`, `-ctv`, `-t`, `-ngl`, `-ncmoe`, `-fa <on|off|auto>`, `-lm <auto|none|mmap|mlock|mmap+mlock|dio>`, `-ot`, `--no-warmup`, `--offline`, `--list-devices` (sin `--cpu-moe`).
  - Del binario `llama-bench-impl.dll` se confirmó el esquema JSON emitido con `-o json` (`avg_ts`, `samples_ts`, `avg_ns`, `samples_ns`, `n_prompt`, `n_gen`, `build_number`, `build_commit`, `backends`).
- **Verificación CLI y caché con `fake_llama_bench`:**
  - `speedia-cli bench tests\fixtures\small_3b_q4_k_m.gguf --bench-bin <fake_llama_bench.exe> --goal fast`: primera ejecución mejoró de `63.2 tok/s gen / 227.0 tok/s pp` a `67.7 tok/s gen / 302.0 tok/s pp` (`+7.1%`) generando los tres perfiles medidos (`builtin:fast`, `builtin:long_context`, `builtin:lightweight`) y alternativas estimadas/medidas; segunda ejecución devolvió inmediatamente `(loaded from cache)` desde `bench_cache.json`.
  - No se descargaron modelos GGUF con pesos reales por regla 6.8 (sin red salvo releases o petición explícita del usuario).
- **Resultados locales verificados (Etapa 5):**
  - `ui/`: `npm run typecheck` (0 errores), `npm run test` (10/10 en 4 archivos: `format.test.ts` 3, `profiles.test.ts` 2, `tuner.test.ts` 3, `i18n/index.test.ts` 2), `npm run build` limpio.
  - Rust: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (95/95: `speedia-core` 46 unit + 2 fixtures, `speedia-platform` 14, `speedia-engine` 13 unit + 9 `lifecycle` + 2 `bench_integration`, `speedia-cli` 1, `speedia-app` 8) y `cargo build --workspace` en verde.
  - Ventana Tauri `target\debug\speedia.exe`: `Title=SpeedIA — Local AI Tuner & Launcher | Responding=True | ExitedCleanly=True`.

## Decisiones tomadas durante la implementación

- **Rust edition 2024 y resolver 3** · aprovechar la versión estable vigente (`1.100.1`) desde el inicio · Etapa 0.
- **Trait `Engine` síncrono en Etapa 0** (`probe`, `build_command`, `start`, `stop`, `status`) con validación estricta de host loopback (`127.0.0.1`, `localhost`, `::1`) y puerto > 0 · evita introducir `async_trait` prematuramente antes de definir la gestión de procesos/HTTP en Etapa 2 · Etapa 0.
- **`WindowsPlatform` devuelve `PlatformError::NotImplemented` en sus stubs; `LinuxPlatform` y `MacOsPlatform` devuelven `PlatformError::Unsupported`** · distingue claramente lo pendiente de Windows (Etapa 3) de las plataformas aún no soportadas (Etapa 8) · Etapa 0 / Etapa 1.
- **Servidor Vite fijado en `127.0.0.1:1420`** · cumple la regla de red local únicamente en loopback · Etapa 0.
- **Iconos generados con `tauri icon` conservando solo los formatos de escritorio** (PNG, ICO, ICNS) · evita ruido de carpetas móviles (`android/`, `ios/`) en esta app de escritorio · Etapa 0.
- **Repositorio remoto en GitHub:** `DAHL13/SpeedIA-local-AI-tuner-launcher` (`https://github.com/DAHL13/SpeedIA-local-AI-tuner-launcher`) · Etapa 0.
- **Enumeración DXGI (`IDXGIFactory1`) para GPUs del sistema en Windows + hilo dedicado para WMI (`Win32_PhysicalMemory`)** · DXGI reporta exactamente memoria dedicada vs compartida y `VendorId`/`DeviceId` sin desbordar los 4 GiB de `Win32_VideoController.AdapterRAM`; aislar WMI en un hilo propio evita colisiones COM STA/MTA con Tauri WebView2 · Etapa 1.
- **Tipo `Detected<T>` (`known` / `unknown` con motivo) en `HardwareFingerprint`** · garantiza serialización explícita y cero panics en toda detección de hardware · Etapa 1.
- **Dependencias Windows (`windows`, `wmi`) bajo `target.'cfg(target_os = "windows")'`** · mantiene compilando y pasando tests el workspace en Linux y macOS en CI · Etapa 1.
- **`reqwest 0.13.5` con `rustls-no-provider` + `rustls 0.23.48` (`ring`)** · evita requerir `cmake` y `nasm` (necesarios para `aws-lc-sys` en Windows MSVC) conservando HTTPS puro con `rustls` en todas las plataformas · Etapa 2.
- **Selección dinámica de releases de `ggml-org/llama.cpp` sobre `/releases?per_page=15` con soporte de `cudart-*` y adaptación `-lm`** · `/releases/latest` solo contenía `nightly-tag.txt` y las builds recientes sustituyeron `--no-mmap`/`--mlock` por `-lm, --load-mode` · Etapa 2.
- **Fixture `tests/fixtures/fake_llama_server.rs` compilado bajo demanda con `rustc`** · permite probar ciclo de vida completo (`/health`, `/slots`, auto-reinicio, descarga por inactividad, aceptación) sin dependencias extra ni binarios externos en CI · Etapa 2.
- **Journal `restore.json` (`speedia.restore_journal.v1`) atómico con archivo temporal + `sync_all` + `rename` y borrado cuando queda vacío** · evita corrupción parcial ante apagado brusco y mantiene limpio el directorio de configuración · Etapa 3.
- **No crear ni duplicar planes de energía en equipos Modern Standby sin `Alto rendimiento`** · `high_performance_plan_id()` devuelve `Ok(None)` y `SystemGuard` avisa con `PowerPlanMissing` conservando el plan original · Etapa 3.
- **Sincronización de bandeja Tauri 2 (`tray-icon`) siempre en hilo secundario con guardia `exiting: AtomicBool`** · `MenuItem::set_text` y `TrayIcon::set_tooltip` usan `run_on_main_thread` + `rx.recv()` y bloquearían si se llaman síncronamente desde el hilo principal o en `RunEvent::Exit` · Etapa 3.
- **Compatibilidad hacia atrás en `EngineSettings` mediante `#[serde(default)]`** · los `engine.json` existentes de Etapa 2 cargan sin error usando valores seguros por defecto (`switch_power_plan = true`, `process_priority = AboveNormal`, `system_dry_run = false`) · Etapa 3.
- **Catálogo único en `crates/speedia-core/data/param_catalog.json` embebido con `include_str!`** · elimina cualquier definición duplicada de flags entre `build_command`, modo Avanzado y futuro autoajuste (Etapa 5) · Etapa 4.
- **Serialización explícita en `TrayController::sync_state` (`sync_lock`) y sanitización de `model_path` en exportación JSON** · evita carreras al reconstruir el submenú de perfiles de la bandeja y evita filtrar rutas locales al compartir perfiles · Etapa 4.
- **Empaquetado Windows con NSIS (`currentUser`, selector EN/ES), MSI (WiX) y ZIP portable con `portable.flag`** · cubre tanto instalación guiada sin privilegios de administrador como ejecución portable sin instalador · Etapa 4.
- **Autoajuste (`llama-bench` driver + caché y checkpoint atómicos en `cache_dir`)** · `bench_cache.json` (`speedia.bench_cache.v1`) indexado por `model_fast_hash + quantization + engine_version + hardware_hash (sin RAM/VRAM volátiles) + power_state` y `tuner_checkpoint.json` (`speedia.tuner_checkpoint.v1`) preservado en cancelación y cortes por presupuesto de tiempo; detección nativa de `--no-warmup` y respaldo `-r 1` en builds antiguas · Etapa 5.
- **Uso compartido de `probe_cached` de `llama-server` para hidratar perfiles desde `bench_cache.json`** · verificado en vivo que `llama-bench.exe --version` y `llama-server.exe --version` devuelven la misma cadena en `b13091`, evitando subprocesos extra al listar o lanzar perfiles · Etapa 5.

## Correcciones de auditoría

### Fase 1 — Fronteras de confianza: descargas, IPC, perfiles y archivos de estado (Completada, 2026-12-09)

- **Alcance completado (13 hallazgos: 12 corregidos, 1 informativo `Sin acción`):** `H-01` (`3b5f1b0`), `H2-01` (`d824ba4`), `H2-02` (`4a73417`), `H-02` (`a6a4630`), `H2-04` (`c3b8597`), `H2-06` (`c406894`), `H2-05` (`64e0088`), `H3-08` (`60e1818`), `H2-08` (`83ca5c5`), `H3-09` (`96ad60f`), `H2-07` (`03160e3`), `H2-10` (`a725c37`) y `H2-12` (`Sin acción`).
- **Decisiones aplicadas:** D3 (host estrictamente `127.0.0.1`), D4 (`download_llama_release(tag, asset_name)` resuelta en backend desde catálogo autorizado), D5 (descarga separada de aceptación explícita mostrando tag/asset/SHA-256 y `cudart` compañero; `--accept` eliminado del CLI), D6 (eliminado el fallback `%TEMP%\speedia` con permisos restrictivos solo-propietario `0o700` / DACL NTFS protegida) y D8 (`extra_args` eliminado; fixtures de test migrados a variables `SPEEDIA_FAKE_SRV_*`).
- **Endurecimiento clave verificado:**
  - Ningún comando IPC acepta URL, ruta de binario, hash ni bandera de aceptación desde el frontend; todos los diálogos de archivos (`pick_model_file`, `pick_custom_engine_binary`, `export_profile_json`, `import_profile_json`) corren en Rust con bloqueo de rutas UNC/dispositivos y de exportación hacia `SpeediaPaths`.
  - Nuevo tipo `ApprovedEngineBinary` fail-closed en todas las rutas de ejecución y sondeo (`llama-server`, `llama-bench`, CLI y Tauri).
  - Descargas y extracción `.zip`/`.tar.gz` acotadas (4 MiB JSON, 2 GiB descarga, 2000 entradas / 1 GiB archivo / 4 GiB total), lista blanca de hosts y redirecciones GitHub, máscara Unix `0o700`/`0o600`, manejo seguro de symlinks/hard links y promoción no destructiva con backup-swap.
  - Archivos de estado (`engine.json`, `profiles.json`, `installed_engines.json`, `bench_cache.json`, `tuner_checkpoint.json`) con lectura acotada, validación semántica completa, cuarentena `.corrupt.*.bak` sin bloquear perfiles integrados, escritura atómica `write_atomic_unique` y serialización de mutaciones en `AppEngineState`.
  - Capacidades de Tauri reducidas a `["core:event:allow-listen", "core:event:allow-unlisten"]`, CSP estricta sin `'unsafe-inline'` (barra `<progress>` nativa), escapado literal seguro en `format_command_line` y `sanitizeDisplayText` (ANSI/BiDi/control) en la UI.
- **Verificación real ejecutada (batería completa):**
  - `ui/`: `npm run typecheck` (0 errores), `npm run test` (11/11 en 4 archivos: `format.test.ts` 4, `profiles.test.ts` 2, `tuner.test.ts` 3, `i18n/index.test.ts` 2), `npm run build` limpio.
  - Rust: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (**118/118**: `speedia-core` 53 unit + 2 `gguf_fixtures`, `speedia-engine` 22 unit + 2 `bench_integration` + 9 `lifecycle`, `speedia-platform` 14, `speedia-app` 15, `speedia-cli` 1) y `cargo build --workspace` en verde.

### Fase 2 — Sistema y procesos: restauración, energía, ciclo de vida del motor (Completada, 2026-12-09)

- **Alcance completado (14 hallazgos, todos corregidos):** `H-06` (`e7b421f`), `H-05` (`9f979e7`), `H-07` (`5aed143`), `H-03` (`9a54eed`), `H-04` (`66d58f8`), `H-08` (`aba5375`), `H-12` (`64432c5`), `H-11` (`2915bf6`), `H-09` (`61fc634`), `H-10` (`c1b76dd`), `H-13` (`d92cd52`), `H-14` (`22e0f16`), `H-15` (`7af2503`) y `H-16` (`76781a0`).
- **Decisiones aplicadas:** D1 (mantener ocultar a bandeja con motor activo, mostrando claramente en la bandeja y en el banner superior de la ventana el estado activo del motor y si el plan de energía de Windows está modificado, con restauración automática al detener o salir), D2 (sin cambio automático de plan de energía en batería por defecto; opción explícita `switch_power_plan_on_battery` en ajustes/UI/CLI) y D7 (`powercfg.exe` resuelto vía `GetSystemDirectoryW` desde `System32`, timeout 10 s, lectura acotada y decodificación OEM con `GetOEMCP()` + `MultiByteToWideChar`).
- **Hallazgo empírico clave:** En Windows 11 en español, `powercfg /list` emite UTF-8 en una consola interactiva `chcp 65001`, pero cuando se lanza con `CREATE_NO_WINDOW` hereda la página de códigos OEM del sistema (`CP850`), emitiendo `0xA1` para `í` (que se corrompía a `\u{FFFD}` antes de `H-06`). Decodificar con `GetOEMCP()` + `MultiByteToWideChar` eliminó la corrupción.
- **Endurecimiento clave verificado:**
  - Exclusión de instancia única (`tauri-plugin-single-instance 2.5.5` en Tauri + `InstanceLock` con Mutex nombrado Win32/`File::try_lock` en CLI y `EngineManager`), bloqueo de archivo `JournalFileLock` (`restore.json.lock`), entradas asociadas a `(owner_pid, session_id)` e identidad de proceso (`GetProcessTimes` + `QueryFullProcessImageNameW`), verificación de vida vía `WaitForSingleObject(handle, 0)` (sin falso positivo por `STILL_ACTIVE == 259` ni `ERROR_ACCESS_DENIED`), cuarentena sin sobrescritura ante `restore.json` corrupto y validación estricta de GUID/PID/límites.
  - Serialización completa de `start`/`stop`/`restart` (`lifecycle_lock`) y bloqueo mutuo entre `llama-server` y `llama-bench` (`TunerController`), contención atómica en Job Object mediante `CREATE_SUSPENDED` + `AssignProcessToJobObject` + `ResumeThread` para motor, `llama-bench` (fail-closed) y todos los sondeos (`run_probe_command` con timeout 15 s, lectura acotada, `current_dir` y cancelación).
  - Lectura de pipes en bytes acotada con conversión UTF-8 lossy (`logs.rs`, `bench.rs`), detección de `mlock` acotada a `run_start_seq` con `PipeReaderHandles::join_with_timeout`, pre-chequeo TCP de puerto ocupado, `--slots` automático para `idle_timeout` con suspensión segura ante `401`/`404`/`501`, tope por trial de 120 s + detección OOM solo en fallo + guarda RAII `TunerRunGuard` y `join_with_timeout(3 s)` al cerrar.
  - Restauración incondicional de entradas reales aunque `dry_run` se active a posteriori (y bloqueo del toggle con motor activo), preservación de prioridad global frente a `builtin:lightweight`, refresco de opciones en `restart()`, eliminación de bloqueos bajo `state.lock()` y doble `powercfg /list`, eliminación de underflow de `Instant`, reporte explícito de `journal_error` en CLI/UI (`ExitCode::FAILURE` en CLI), propagación de errores de rollback/prioridad, distinción de `BELOW_NORMAL`/`IDLE` y rotación segura de logs.
- **Verificación real ejecutada (batería completa):**
  - `ui/`: `npm run typecheck` (0 errores), `npm run test` (**14/14** en 5 archivos: `format.test.ts` 4, `profiles.test.ts` 2, `tuner.test.ts` 3, `safety.test.ts` 3, `i18n/index.test.ts` 2), `npm run build` limpio.
  - Rust: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (**156/156**: `speedia-core` 55 unit + 2 `gguf_fixtures`, `speedia-engine` 28 unit + 3 `bench_integration` + 15 `lifecycle`, `speedia-platform` 33, `speedia-app` 18, `speedia-cli` 2) y `cargo build --workspace` en verde.

### Fase 3 — Núcleo (GGUF, planificador, autoajuste), CI, dependencias y interfaz (Completada, 2026-12-10)

- **Alcance completado (16 hallazgos: 15 corregidos, 1 parcial por bloqueador externo en crates.io / toolchain):** `H3-01` (`ce79be1`), `H3-02` (`1611277`), `H3-03` (`55a7b5f`), `H3-04` (`d6d225e`), `H3-12` (`e738fd4`), `H3-05` (`7e631ff`), `H3-06` (`8787412`), `H3-07` (`91fcdfb`), `H3-10` (`b1c2039`), `H2-03` (`81490c1`), `H2-09` (`bfd3ac5`), `H2-11` (`a34b95e`, *Parcial*), `H3-14` (`959cf98`), `H3-15` (`3088add`), `H3-13` (`fbf9167`) y `H3-11` (`0417c25`).
- **Endurecimiento clave verificado:**
  - **GGUF y planificador (`H3-01`, `H3-02`, `H3-03`, `H3-04`):** profundidad máxima de arrays anidados (`MAX_ARRAY_DEPTH = 8`), presupuesto global de bytes (`256 MiB`) y elementos (`8M`), lectura incremental por bloques de 4 KiB y `HashMap` acotado por arquitectura; búsqueda binaria `O(log n_layers)` en `max_fitting_gpu_layers` y cotas superiores de hiperparámetros; eliminación del doble descuento de `os_reserve` y soporte a GGUF multiparte (`split.count`/`split.no`, aviso `SplitModelIncomplete`); planificación MoE con fracción dinámica no-experto, reparto continuo de `split_layer_bytes` sobre `n_layers + 1`, fallback por nombre de archivo (`TQ1_0`/`TQ2_0`) y rechazo de valores no finitos/negativos en logs KV.
  - **Autoajuste y hardware (`H3-12`, `H3-05`, `H3-06`, `H3-07`, `H3-10`, `H3-11`):** `compute_bench_deadline` con `checked_add`, `midpoint()` sin overflow, `GgufFixtureBuilder` acotado a `#[cfg(any(test, feature = "test-fixtures"))]`, propagación de `--cpu-moe`/`-ncmoe` en `BenchRunParams`, parser streaming JSON/JSONL tolerante a logs con corchetes, búsqueda por pasos libre de contaminación de `ubatch_size`/sesgo/deriva con bisección OOM en Step 2 y `estimated_only` fiel; clave de caché aislada por `engine_backends`/`goal`/`workload_signature` con SHA-256 prefijado por longitud y reanudación validada de checkpoints; deduplicación DXGI por `AdapterLuid` con bucle acotado (`0..64`) distinguiendo `DXGI_ERROR_NOT_FOUND`, WMI `Win32_PhysicalMemory` cacheado en `OnceLock` con timeout de 3 s, filtrado estricto de `--list-devices` y clasificación corregida de APUs `RX Vega` / LPDDR.
  - **CI, releases y licencias (`H2-03`, `H2-09`, `H2-11`):** `release.yml` sin interpolación PowerShell (variables `env:` + validación SemVer), `permissions: {}` global con jobs separados (`package-windows` `contents: read` con checkout de `refs/tags/<tag>` y validación frente a `tauri.conf.json`; `publish-release` `contents: write` sin `--clobber`); acciones fijadas por SHA de 40 caracteres y `persist-credentials: false` en `ci.yml` y `release.yml`, job `security-audit` (`npm audit --audit-level=moderate`, `cargo audit`, `cargo deny check`) + clippy `-D clippy::unwrap_used`, `deny.toml`, `.github/dependabot.yml`, limpieza de `$ReleaseDir` y comprobación estricta de NSIS/MSI en `package-windows.ps1`; `THIRD_PARTY_LICENSES.txt` generado desde `cargo metadata --locked` (incluyendo avisos/fuentes MPL-2.0 §3.3 de los 5 crates y textos completos de licencias) empaquetado en portable ZIP y `tauri.conf.json` (`bundle.resources`), y eliminación de `@tauri-apps/plugin-dialog` sin uso en `ui/package.json`.
  - **Accesibilidad, localización y pruebas (`H3-14`, `H3-15`, `H3-13`):** paleta ajustada a WCAG 2.1 AA (`--ok #56d364`, `--warn #e3b341`, `--err #ff7b72`, `--border-control #6e7681`), navegación de teclado WAI-ARIA Radio Group con `tabIndex` rotatorio en `SimpleModePanel`, `document.documentElement.lang`/`document.title` sincronizados, `<label>` único + `aria-describedby` en `AdvancedParamsPanel`, `<h2>` y `.diff-table-wrap` en `TunerPanel`, `tabIndex={0}` en contenedores desplazables; redacción corregida de `memory_lock_skipped_tight` y localización completa al español de notas GPU, alternativas, tuner, flags omitidos, recuperación, dry-run, prioridades y diálogos nativos; cobertura ampliada en `gguf.rs`, `planner.rs` (corrigiendo `compare_kv_estimate` cuando `reported_bytes == 0`), `tuner.rs`, E2E de `speedia-cli` y pruebas DOM de componentes React (`@testing-library/react`, `@testing-library/jest-dom`, `jsdom`).
- **Verificaciones empíricas relevantes:**
  - `tar 0.4.46` sigue siendo la última versión publicada en crates.io (`0.4.47` aún no está publicada, verificado vía API `crates.io/api/v1/crates/tar`); `CVE-2026-70622` (`Builder::append_dir_all`) no es alcanzable en SpeedIA y está vigilada por test y Dependabot.
  - `cmake` y `nasm` no están instalados en el host Windows MSVC, confirmando que `aws-lc-rs` rompería compilaciones locales; se mantiene `rustls::crypto::ring` (`0.17.14`) documentado en `download.rs`.
- **Verificación real ejecutada (batería completa):**
  - `ui/`: `npm run typecheck` (0 errores), `npm run test` (**26/26** en 8 archivos: `format.test.ts` 4, `profiles.test.ts` 2, `tuner.test.ts` 3, `safety.test.ts` 3, `a11y.test.ts` 4, `i18n/index.test.ts` 3, `localize.test.ts` 3, `Components.test.tsx` 4), `npm run build` limpio, `npm audit --audit-level=moderate` (0 vulnerabilidades).
  - Rust: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used`, `cargo test --workspace` (**186/186**: `speedia-core` 79 unit + 2 `gguf_fixtures`, `speedia-engine` 29 unit + 3 `bench_integration` + 15 `lifecycle`, `speedia-platform` 34, `speedia-app` 21, `speedia-cli` 2 unit + 1 `cli_e2e`) y `cargo build --workspace` en verde.

### Fase 4 — Remanentes de la verificación (Completada, 2026-12-10)

- **Alcance completado (15 hallazgos `V-01`..`V-15`, todos corregidos en 15 commits dedicados):** `V-01` (`eae9342`), `V-02` (`81466fc`), `V-03` (`8d7f247`), `V-04` (`3394946`), `V-05` (`dc81624`), `V-06` (`3591421`), `V-07` (`86cd0bf`), `V-08` (`3edd4e5`), `V-09` (`679df33`), `V-10` (`40e2ad4`), `V-11` (`6138063`), `V-12` (`08083b9`), `V-13` (`2697134`), `V-14` (`5d6efdc`) y `V-15` (`d3845af`).
- **Endurecimiento y correcciones verificadas:**
  - **Autoajuste y concurrencia (`V-01`, `V-02`, `V-03`, `V-04`, `V-05`):** persistido `TunerCheckpoint` tras `commit_step_best` incluso al agotarse el presupuesto; creado `scope_dir` antes de canonicalizar el Mutex Windows en `InstanceLock::try_acquire` para exclusión mutua desde arranque limpio; serializadas todas las E/S de `bench_cache.json` y `tuner_checkpoint.json` bajo `state.bench_io_lock` vía `run_autotune_with_io_lock`/`run_autotune_with_engine_and_io_lock` (sin sostener el lock durante `llama-bench`); sondeo y caché de `llama-bench` (`AppEngineState::probe_bench_cached` / `resolve_bench_cache_identity`) para alinear la clave entre UI/perfil/autoajuste y preservar `allow_kv_quality_loss` del checkpoint; reconstrucción de `peak_tg`/`peak_pp` filtrada a ensayos `Baseline`/`Accepted`.
  - **Heurísticas, planificador y caché WMI (`V-06`, `V-14`, `V-15`):** piso mínimo `128` para `ctx_size` en `heuristics.rs` y omisión de `-c` en modelos diminutos (`context_length < 128`); comprobación de `moe_eval.ram.fits` antes de activar `suggested_cpu_moe` y sobrescribir `suggested_gpu_layers` en `planner.rs`; reemplazo de `OnceLock<Result<...>>` por `RamDetailsCache` (`OnceLock<RamHardwareDetails>` + `Mutex` single-flight) en `crates/speedia-platform/src/windows.rs` para cachear solo resultados `Ok(...)`. *(Discrepancia documentada: el plan citaba `hardware.rs` para `RAM_DETAILS_CACHE`, pero reside en `crates/speedia-platform/src/windows.rs`.)*
  - **Auditoría de dependencias, accesibilidad y localización (`V-07`, `V-08`, `V-09`):** ejecutados localmente `cargo audit --no-fetch` (0 vulnerabilidades sobre 1640 advisories; 4 avisos `unmaintained` en transitivas `chrono`/`zbus_names`/`zvariant`/`zvariant_derive`) y `cargo deny check` —detectando y corrigiendo fallo en `bans` mediante `allow-wildcard-paths = true` en `deny.toml` y `publish = false` en los 5 manifests del workspace (`advisories ok, bans ok, licenses ok, sources ok`)—; corregida jerarquía `<h3>`/`<h4>` en `TunerPanel.tsx` y `role="region"` en `.diff-table-wrap`/`.command-box`; añadido `EngineNoteCode` (`last_note_code`) localizado `en`/`es` y visible en `EnginePanel.tsx` en cualquier estado del motor.
  - **Recuperación, permisos, instalación y bloqueos (`V-10`, `V-11`, `V-12`, `V-13`):** reintentos de compartición en Windows `5`/`32` en `quarantine_corrupt_file` (`rename_with_windows_retry`) y banner visible en `App.tsx` (`get_quarantine_notices`, `dismiss_quarantine_notices`, `"state://quarantined"`); `ensure_private_dir` y `ensure_dirs`/`ensure_dirs_with_warnings` en arranque (`src-tauri` y `speedia-cli`), `ProfileStore`/`RestoreJournal` (`write_atomic_unique`), `SystemGuard` (`DirectoryPermissionsFailed`) y `open_log_writer` (con `restrict_file_permissions` `0o600` Unix), además de verificación de propietario previo en Windows y propagación de avisos en `apply_windows_owner_only_dacl`; serialización de `accept_managed_engine` bajo `download_lock`; limpieza de `install_dir` parcial antes de restaurar `.old` en el rollback de `promote_staged_install`.
- **Verificación real ejecutada (batería completa):**
  - `ui/`: `npm run typecheck` (0 errores), `npm run test` (**27/27** en 8 archivos: `tuner.test.ts` 3, `profiles.test.ts` 2, `format.test.ts` 4, `safety.test.ts` 3, `a11y.test.ts` 4, `i18n/index.test.ts` 3, `localize.test.ts` 3, `Components.test.tsx` 5), `npm run build` limpio, `npm audit --audit-level=moderate` (`found 0 vulnerabilities`).
  - Rust y suministros: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used`, `cargo test --workspace` (**202/202**: `speedia-core` 86 unit + 2 `gguf_fixtures`, `speedia-engine` 32 unit + 3 `bench_integration` + 15 `lifecycle`, `speedia-platform` 35, `speedia-app` 26, `speedia-cli` 2 unit + 1 `cli_e2e`), `cargo build --workspace`, `cargo audit --no-fetch` (0 vulnerabilidades) y `cargo deny check` (`advisories ok, bans ok, licenses ok, sources ok`) en verde.

### Fase 5 — Residuales de la segunda verificación (Completada, 2026-12-10)

- **Alcance completado (3 ítems `W-01`..`W-03`, todos corregidos):** `W-01` (`239f04a`), `W-02` (`c14c702`, `94962de`) y `W-03` (`cd8cfd6`).
- **Decisión aplicada:** D9 (un propietario inesperado del directorio de datos en Windows produce un aviso visible en banner con ruta y SID del propietario sin bloquear el arranque ni sobrescribir la DACL; solo es fatal si el directorio no se puede crear o escribir, mostrando siempre un diálogo de error nativo y nunca una salida silenciosa).
- **Correcciones verificadas:**
  - **`W-01` (`V-11` / D9):** `verify_windows_dir_owner_with_query` en `crates/speedia-engine/src/paths.rs` devuelve `Ok(Some(warning))` con la ruta y el SID inesperado manteniendo `SE_DACL_PROTECTED` cuando el propietario coincide; añadida verificación de escritura `verify_dir_writable`, diálogo modal Win32 (`MessageBoxW` en `show_fatal_startup_error`) para errores fatales de resolución/creación/escritura/construcción Tauri, y banner visible `DirectoryPermissionsBanner` en `ui/src/App.tsx` (más detalle con ruta/SID en `SystemSafetyPanel.tsx`).
  - **`W-02` (`V-04`):** añadido `TunerCheckpointOptions` a `TunerCheckpointSummary` y comprobación de `cp.binary_path` en `checkpoint_matches_runtime_env`; `resolve_tuner_options_for_start` hereda `cp.options` al reanudar (`resume: true`) aunque la interfaz envíe valores por defecto; `TunerPanel.tsx` refleja y bloquea las opciones del checkpoint mientras existe un punto de control reanudable y exige confirmación explícita inline antes de descartarlo.
  - **`W-03` (`V-11`):** eliminada la llamada duplicada a `ensure_dirs()` en `run()` pasando los avisos obtenidos una sola vez desde `prepare_startup_state_with_hooks` a `AppEngineState::with_platform_and_dir_warnings`.
  - **Backlog:** añadido el residual de `H3-04` (banda intermedia `~25.5–29 GiB` en modelos MoE en `planner.rs`) en la sección de bajos de `docs/audit/BACKLOG_AUDITORIA.md`.
- **Verificación real ejecutada (batería completa):**
  - `ui/`: `npm run typecheck` (0 errores), `npm run test` (**29/29** en 8 archivos: `tuner.test.ts` 3, `profiles.test.ts` 2, `format.test.ts` 4, `safety.test.ts` 3, `a11y.test.ts` 4, `i18n/index.test.ts` 3, `localize.test.ts` 3, `Components.test.tsx` 7), `npm run build` limpio.
  - Rust: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used`, `cargo test --workspace` (**208/208**: `speedia-core` 86 unit + 2 `gguf_fixtures`, `speedia-engine` 34 unit + 3 `bench_integration` + 15 `lifecycle`, `speedia-platform` 35, `speedia-app` 30, `speedia-cli` 2 unit + 1 `cli_e2e`) y `cargo build --workspace` en verde.

### Fase 6 — Hallazgos de las pruebas reales (Completada, 2026-12-18)

- **Alcance completado (8 ítems `T-01`..`T-08`, todos corregidos):** `T-01` (`282aa3a`), `T-02` (`d7c4cd0`), `T-03` (`1ad9cb8`), `T-04` (`09d2a5a`), `T-05` (`846e697`), `T-06` (`220bfd1`), `T-07` (`7548a89`, `0352221`) y `T-08` (`e55ecb2`).
- **Decisiones aplicadas:** D10 (referencia primaria del informe contra valores por defecto de `llama.cpp` sin flags de ajuste medidos en la misma sesión, mostrando también delta frente a heurística y recomendando "no ajustar" con flags mínimos si los defaults ganan o mejora < 3 %), D11 (caché parcial marcada con `complete: false` y `steps_done`/`steps_total` al agotar presupuesto, usable con aviso de `bench --resume` y nunca sobrescribiendo entradas completas) y D12 (transparencia `[measured]`/`[estimated]` — `Medido`/`Estimado` en UI — en todo perfil mostrado sin copiar cifras crudas de otra configuración).
- **Cambio de búsqueda del autoajuste y justificación (`T-03`):**
  - En pruebas reales con Llama 3.2 3B (`~40 s`/ensayo), el espacio previo de 19 pasos (hasta 6 candidatos de hilos `3, 5, 7, 9, 12` más lotes y microlotes completos) agotaba el presupuesto por defecto de 600 s en el paso 15/19 sin avisar previamente al usuario.
  - **Cambios aplicados:** (1) estimación previa tras el primer ensayo (`pasos × tiempo_del_ensayo`) con aviso inmediato en CLI/UI y sugerencia `--budget-secs` cuando excede el presupuesto; (2) presupuesto por defecto adaptativo `clamp(ceil(estimado × 1.2), 600, 1800)` s (el valor explícito `--budget-secs` / UI editada siempre tiene prioridad); (3) reducción de candidatos de hilos a como máximo 3 valores focalizados alrededor de la heurística (`phys/2`, heurística, `logical`), ordenando `batch_candidates` (`1024, 512, 256, 128, 2048`) y moviendo valores implícitos al final cuando ganan los defaults; y (4) parada temprana dentro de cada paso tras 2 candidatos consecutivos sin mejora (`MAX_CONSECUTIVE_NON_IMPROVING = 2`), manteniendo íntegras las repeticiones completas (`-r`) y la regla de ruido del 3 % para confirmar ganadores.
- **Verificaciones empíricas relevantes (Fase 6):**
  - **`T-07` (`llama.cpp b13091-vulkan`):** verificado en `--help` real que `llama-bench.exe` soporta `-nopo, --no-op-offload <0|1> (default: 0)` (parámetro numérico `<0|1>`) mientras que `llama-server.exe` soporta `--op-offload, --no-op-offload` (flag booleano). Se añadió `no_op_offload` en `param_catalog.json` (`risk: "advanced"`, `benchmarked: true`, 18 parámetros totales / 16 en Avanzado) y paso 2b únicamente cuando `-ngl 0` gana en un backend GPU, adoptando solo si mejora `tg` o `pp` >= 3 % sin perder `tg`.
  - **`T-08` (reproducción en vivo `Ctrl+C` vía ConPTY):** ejecutado `speedia-cli run "C:\Modelos\Llama-3.2-3B-Instruct-Q4_K_M.gguf" --port 18089 --ctx 512` con `Ctrl+C` (`0x03`) real tras `Engine ready` (`PID 21900`): el servidor cerró limpiamente (`ExitCode=0`, `[System] Cleared priority change for PID 21900`) y `speedia-cli system status` reportó `Pending journal entries: 0` (entrada obsoleta no reproducible en cierre limpio simple). Se endureció además el registro del manejador `Ctrl+C` antes de `manager.start()` y durante el apagado para evitar abortos antes de `restore_all()`, se eliminó el aviso repetido de "cierre inesperado previo" en `--dry-run` y se sustituyó `"PID 0"` por `"the engine process"` / `"el proceso del motor"`.
- **Otras correcciones verificadas:** migración a esquemas `v2` (`bench_cache.v2`, `tuner_report.v2`, `tuner_checkpoint.v2`) con invalidación limpia y aviso de entradas `v1` (`T-01`); `is_estimated` en `BenchResult`, estabilización de `LongContext` exigiendo >= 3 % en `pp` y estimación escalada en perfiles derivados no medidos (`T-04`); formateador limpio sin `Some(..)`/`None` en `bench`, `profile list`, `profile suggest` y `system status` (`T-05`); `ProgressPlan` dinámico hasta `N/N` (`100 %`) y supresión de líneas de progreso duplicadas en CLI (`T-06`).
- **Verificación real ejecutada (batería completa):**
  - `ui/`: `npm run typecheck` (0 errores), `npm run test` (**29/29** en 8 archivos: `tuner.test.ts` 3, `profiles.test.ts` 2, `format.test.ts` 4, `safety.test.ts` 3, `a11y.test.ts` 4, `i18n/index.test.ts` 3, `localize.test.ts` 3, `Components.test.tsx` 7), `npm run build` limpio.
  - Rust: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used`, `cargo test --workspace` (**231/231**: `speedia-core` 93 unit + 2 `gguf_fixtures`, `speedia-engine` 37 unit + 6 `bench_integration` + 15 `lifecycle`, `speedia-platform` 37, `speedia-app` 30, `speedia-cli` 10 unit + 1 `cli_e2e`) y `cargo build --workspace` en verde.
- **Estado global de auditoría:** Completadas las **6 fases** (`H-01`..`H3-15`, `V-01`..`V-15`, `W-01`..`W-03` y `T-01`..`T-08`) y documentadas en `docs/audit/CORRECCIONES_ESTADO.md`; los elementos diferidos fuera del alcance permanecen en `docs/audit/BACKLOG_AUDITORIA.md`.

## Pendientes y problemas abiertos

- El repositorio en GitHub (`DAHL13/SpeedIA-local-AI-tuner-launcher`) fue creado como privado inicialmente; hacerlo público cuando corresponda para la primera release (`v0.1.0`).
- `llama-server.exe` `b13091` no imprime el desglose de bytes de caché KV en stdout/stderr con el nivel de log por defecto (solo `kv_unified = 'true'`, `n_slots`, `n_ctx_slot`), por lo que `plan --compare-log` requiere ejecutar el servidor con `--verbose` o usar el contraste de `--fit` / `llama-fit-params` cuando se quiera validar KV contra logs en etapas posteriores.
- La ejecución manual de **Optimizar** / `speedia-cli bench` sobre un `.gguf` con pesos reales queda pendiente de que el usuario suministre un modelo local (siguiendo 6.8 de no descargar modelos sin petición explícita), habiendo quedado validado el pipeline completo contra `llama-bench.exe` `b13091` (`--version`/`--help`) y `fake_llama_bench.rs`.
- **TODO (`H-16` / Fase 2):** Valorar un intento breve de apagado ordenado de `llama-server` antes de `TerminateProcess`/`child.kill()` si futuras versiones de `llama.cpp` exponen un mecanismo limpio sin ventana de consola en Windows.
- **TODO (`H-16` / Etapa 8):** Implementar contención de procesos Unix (`setpgid`/`killpg` y `PR_SET_PDEATHSIG` en Linux) en `crates/speedia-engine/src/job_object.rs` al abordar el soporte completo de Linux/macOS en Etapa 8.
- **TODO (`D7` / mejora futura):** Migrar la consulta/cambio de planes de energía de `System32\powercfg.exe` a las APIs nativas Win32 (`powrprof.dll`: `PowerGetActiveScheme`, `PowerSetActiveScheme`, `PowerEnumerate`).
- **TODO (`H2-11` / externo):** Actualizar `tar` en `Cargo.toml`/`Cargo.lock` a `>= 0.4.47` en cuanto se publique en crates.io (cubierto por Dependabot; `CVE-2026-70622` en `append_dir_all` no es alcanzable) y evaluar la migración desde `rustls::crypto::ring` cuando exista un proveedor `rustls 0.24`/prebuilt que no exija `cmake`+`nasm` en Windows MSVC.

## Historial

- **2026-12-08 — Etapa 0:** Base del repositorio creada y verificada (workspace Rust, Tauri 2 + React/TS/Vite + i18n es/en, traits `Platform` y `Engine`, CLI stub, CI multiplataforma en GitHub Actions, documentación y plantillas).
- **2026-12-08 — Etapa 1:** Detección de hardware (`HardwareFingerprint` + `sysinfo` + WMI RAM + DXGI GPUs + estado de energía), lector GGUF mínimo v2/v3 con fixtures, planificador de memoria RAM/VRAM con alternativas ordenadas, subcomandos `detect` y `plan` en `speedia-cli`, comandos IPC y pantalla mínima localizada en Tauri + React.
- **2026-12-08 — Etapa 2:** Descubrimiento y descarga verificada (HTTPS/tamaño/SHA-256) de `llama.cpp` con aceptación explícita, detección de versión/flags y adaptación dinámica en `build_command`, ciclo de vida completo con `/health`, Job Object en Windows, rotación de logs, descarga por inactividad, subcomandos `engine`/`run` en CLI e interfaz completa en React/Tauri; validado en vivo con `b13091-vulkan` y `stories15M-q4_0.gguf`.
- **2026-12-09 — Etapa 3:** Journal atómico `restore.json` (`speedia.restore_journal.v1`) y orquestador `SystemGuard` (sección 6.4) con modo `dry-run`, gestión de planes de energía (`powercfg`) con manejo de planes ausentes en Modern Standby, prioridad de proceso Win32 (`ABOVE_NORMAL`/`HIGH`, nunca `REALTIME`), fallback automático ante fallo de `mlock`, recuperación al iniciar tras cierre inesperado, subcomandos `system {status, recover}`, bandeja del sistema en Tauri 2 (`tray-icon`), panel y alerta de recuperación localizados (`en`/`es`), y suite de tests con `MockPlatform` y pruebas en vivo en Windows 11.
- **2026-12-09 — Etapa 4:** Catálogo de parámetros como datos (`param_catalog.json`) gobernando `build_command` y la UI avanzada, heurísticas iniciales (sección 6.6) con perfiles `Rápido`/`Contexto largo`/`Ligero`, guardado/exportación/importación JSON (`profiles.json`), cambio de perfil desde la bandeja del sistema, modo Simple y modo Avanzado en UI, subcomandos `profile` y `--profile` en CLI, empaquetado Windows (NSIS, MSI, ZIP portable con `portable.flag` y `SHA256SUMS.txt`), workflow de release y publicación `v0.1.0`.
- **2026-12-09 — Etapa 5:** Núcleo de autoajuste (`speedia-core::tuner`) con descenso coordinado de sección 6.5, mediana de `samples_ts`, regla de ruido del 3 %, caché (`bench_cache.json`), checkpoints reanudables (`tuner_checkpoint.json`), generación de los 3 perfiles medidos y alternativas estimadas; driver `llama-bench` (`speedia-engine::bench`) con Job Object, cancelación y OOM backoff; fixture `fake_llama_bench.rs` e integración; `speedia-cli bench`; `TunerController`, 5 comandos IPC e hidratación automática de perfiles en Tauri; panel **Optimizar** en UI (`en`/`es`) para modo Simple y Avanzado.
- **2026-12-09 — Auditoría Fase 1:** Completada la Fase 1 de correcciones de fronteras de confianza (`H-01`, `H2-01`, `H2-02`, `H-02`, `H2-04`, `H2-06`, `H2-05`, `H3-08`, `H2-08`, `H3-09`, `H2-07`, `H2-10` corregidos; `H2-12` verificado sin acción). Batería completa en verde (118/118 Rust, 11/11 UI).
- **2026-12-09 — Auditoría Fase 2:** Completada la Fase 2 de sistema y procesos (`H-06`, `H-05`, `H-07`, `H-03`, `H-04`, `H-08`, `H-12`, `H-11`, `H-09`, `H-10`, `H-13`, `H-14`, `H-15`, `H-16` — 14/14 corregidos; decisiones D1, D2 y D7 aplicadas). Batería completa en verde (156/156 Rust, 14/14 UI).
- **2026-12-10 — Auditoría Fase 3:** Completada la Fase 3 de núcleo, CI, dependencias e interfaz (`H3-01`..`H3-07`, `H3-10`..`H3-15`, `H2-03`, `H2-09` corregidos; `H2-11` parcial por `tar 0.4.47` aún no publicado en crates.io y `aws-lc-sys` requiriendo `cmake`+`nasm` en Windows MSVC). Batería completa en verde (186/186 Rust, 26/26 UI, 0 vulnerabilidades `npm audit`, 0 avisos `clippy::unwrap_used`).
- **2026-12-10 — Auditoría Fase 4:** Completada la Fase 4 de remanentes de verificación (`V-01`..`V-15`, 15/15 corregidos). Batería completa en verde (202/202 Rust, 27/27 UI, `cargo fmt`/`clippy`/`clippy::unwrap_used`/`build`, `cargo audit`, `cargo deny check` y `npm audit` sin vulnerabilidades).
- **2026-12-10 — Auditoría Fase 5:** Completada la Fase 5 de residuales de la segunda verificación (`W-01`, `W-02`, `W-03` — 3/3 corregidos; decisión D9 aplicada y residual `H3-04` anotado en `BACKLOG_AUDITORIA.md`). Batería completa en verde (208/208 Rust, 29/29 UI, `cargo fmt`/`clippy`/`clippy::unwrap_used`/`build`).
- **2026-12-18 — Auditoría Fase 6:** Completada la Fase 6 de hallazgos de pruebas reales (`T-01`..`T-08` — 8/8 corregidos; decisiones D10, D11 y D12 aplicadas; verificado `--no-op-offload` en `b13091-vulkan` y reproducción en vivo `Ctrl+C` vía ConPTY). Batería completa en verde (231/231 Rust, 29/29 UI, `cargo fmt`/`clippy`/`clippy::unwrap_used`/`build`).
