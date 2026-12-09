# SpeedIA — Progreso

Este archivo es la memoria del proyecto entre conversaciones. Léelo al empezar tu etapa y actualízalo al terminar.

## Estado de las etapas

| Etapa | Estado |
| --- | --- |
| 0 — Base del repositorio | Completada |
| 1 — Hardware, GGUF y planificador de memoria | Pendiente |
| 2 — Gestión del motor | Pendiente |
| 3 — Integración con Windows y seguridad | Pendiente |
| 4 — Parámetros, perfiles y MVP (release v0.1.0) | Pendiente |
| 5 — Autoajuste | Pendiente |
| 6 — Explorador de modelos y telemetría | Pendiente |
| 7 — Experiencia, panel web y documentación (release v0.2.0) | Pendiente |
| 8 — Multiplataforma y Ollama | Pendiente |
| 9 — Comunidad (posterior) | Pendiente |

Estados posibles: Pendiente · En curso · Completada.

## Última etapa completada

Etapa 0 — Base del repositorio (2026-12-08).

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
   - CLI de desarrollo: `cargo run -p speedia-cli -- info` o `cargo run -p speedia-cli -- detect`
   - App de escritorio Tauri (desarrollo): `cd ui; npm run tauri dev`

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

## Decisiones tomadas durante la implementación

- **Rust edition 2024 y resolver 3** · aprovechar la versión estable vigente (`1.100.1`) desde el inicio · Etapa 0.
- **Trait `Engine` síncrono en Etapa 0** (`probe`, `build_command`, `start`, `stop`, `status`) con validación estricta de host loopback (`127.0.0.1`, `localhost`, `::1`) y puerto > 0 · evita introducir `async_trait` prematuramente antes de definir la gestión de procesos/HTTP en Etapa 2 · Etapa 0.
- **`WindowsPlatform` devuelve `PlatformError::NotImplemented` en sus stubs; `LinuxPlatform` y `MacOsPlatform` devuelven `PlatformError::Unsupported`** · distingue claramente lo pendiente de Windows (Etapas 1 y 3) de las plataformas aún no soportadas (Etapa 8) · Etapa 0.
- **Servidor Vite fijado en `127.0.0.1:1420`** · cumple la regla de red local únicamente en loopback · Etapa 0.
- **Iconos generados con `tauri icon` conservando solo los formatos de escritorio** (PNG, ICO, ICNS) · evita ruido de carpetas móviles (`android/`, `ios/`) en esta app de escritorio · Etapa 0.
- **Repositorio remoto en GitHub:** `DAHL13/SpeedIA-local-AI-tuner-launcher` (`https://github.com/DAHL13/SpeedIA-local-AI-tuner-launcher`) · Etapa 0.

## Pendientes y problemas abiertos

- El repositorio en GitHub (`DAHL13/SpeedIA-local-AI-tuner-launcher`) fue creado como privado inicialmente; hacerlo público cuando corresponda para la primera release (`v0.1.0`).
- No hay bloqueos pendientes para comenzar la Etapa 1 (`docs/plan/ETAPA_1_hardware-planificador.md`).

## Historial

- **2026-12-08 — Etapa 0:** Base del repositorio creada y verificada (workspace Rust, Tauri 2 + React/TS/Vite + i18n es/en, traits `Platform` y `Engine`, CLI stub, CI multiplataforma en GitHub Actions, documentación y plantillas).
