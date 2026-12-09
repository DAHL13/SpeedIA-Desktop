# SpeedIA — Optimizador y lanzador de IA local

[Read in English (README.md)](README.md)

**SpeedIA** es una aplicación de escritorio ligera y de código abierto que detecta el hardware de tu equipo, mide el rendimiento real y configura motores de inferencia local (`llama.cpp` primero y `Ollama` más adelante) para sacar el máximo provecho a cualquier modelo GGUF.

> **Estado:** MVP `v0.1.0` (Etapas 0–4 completadas). Ya incluye detección de hardware, planificador GGUF, gestión de `llama.cpp`, integración segura con Windows y bandeja, catálogo de parámetros como datos, modo Simple y Avanzado y perfiles heurísticos/JSON. El benchmark automático (Etapa 5) y explorador/telemetría (Etapa 6) continúan según [`docs/plan/`](docs/plan/00_CONTEXTO.md).

## Principios

- **Medir, no suponer:** las decisiones de ajuste se basan en benchmarks reales.
- **Fácil primero, potente después:** metas en un clic (`Rápido`, `Contexto largo`, `Ligero`) junto con control total de parámetros.
- **Transparente y solo local:** muestra siempre el comando generado; los servidores locales escuchan únicamente en `127.0.0.1` y sin telemetría.
- **Reversible y seguro:** cualquier cambio temporal del sistema (plan de energía, prioridad de proceso) se registra en un journal y se revierte incluso tras un cierre inesperado.
- **Núcleo independiente del sistema operativo:** la lógica de dominio vive en `speedia-core`, mientras que los adaptadores de sistema quedan detrás del trait `Platform` (Windows primero; Linux y macOS devuelven actualmente no soportado).

## Estructura del repositorio

```text
SpeedIA/
├─ Cargo.toml                  # Workspace de Rust
├─ crates/
│  ├─ speedia-core/            # Dominio puro, esquemas, planificador y tuner
│  ├─ speedia-engine/          # Trait Engine, gestión de llama.cpp y constructor de comandos
│  ├─ speedia-platform/        # Trait Platform + adaptadores Windows/Linux/macOS
│  └─ speedia-cli/             # CLI de desarrollo (info, detect, plan, bench, run)
├─ src-tauri/                  # Aplicación de escritorio Tauri 2
├─ ui/                         # Interfaz React + TypeScript + Vite (i18n: es/en)
├─ tests/fixtures/             # Fixtures de metadatos GGUF y motores simulados
├─ docs/                       # Arquitectura y planes por etapa
└─ .github/workflows/          # CI (fmt, clippy, tests, UI y matriz multiplataforma)
```

## Requisitos previos (Windows)

- **Rust** (canal estable, target `x86_64-pc-windows-msvc`, con `rustfmt` y `clippy`)
- **Microsoft C++ Build Tools** (carga de trabajo *Desarrollo para el escritorio con C++*, con MSVC y Windows 10/11 SDK)
- **Microsoft Edge WebView2 Runtime** (preinstalado en Windows 10/11)
- **Node.js** 24+ y npm

## Compilar, probar y ejecutar

```powershell
# 1. Instalar dependencias de la interfaz y compilar el frontend
cd ui
npm ci
npm run typecheck
npm run test
npm run build
cd ..

# 2. Comprobar formato, lints, tests y compilar el workspace de Rust
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace

# 3. Ejecutar la CLI de desarrollo o abrir la app de escritorio Tauri (inicia Vite + Tauri)
cargo run -p speedia-cli -- info
cd ui
npm run tauri dev
```

## Funcionalidades en `v0.1.0`

- **Modo Simple:** Elige un modelo `.gguf`, selecciona **Rápido**, **Contexto largo** o **Ligero** (o un perfil personalizado) y pulsa **Lanzar** viendo el comando exacto generado.
- **Modo Avanzado:** Editor generado desde `param_catalog.json` con niveles de riesgo, tabla de diferencias frente al perfil elegido, gestión de perfiles y exportación/importación JSON (sin rutas locales).
- **Cambio rápido desde la bandeja:** Consulta el estado, cambia el perfil activo o inicia/detiene `llama-server` desde el área de notificaciones de Windows.
- **Instalador y versión portable:**
  - Instala con `SpeedIA-0.1.0-windows-x64-setup.exe` (o `.msi`), o descomprime `SpeedIA-0.1.0-windows-x64-portable.zip` (conservando `portable.flag` junto a `speedia.exe` para guardar todo en `./data/`).
  - Para empaquetar localmente en Windows: `powershell -ExecutionPolicy Bypass -File scripts/package-windows.ps1`.

## Aviso sobre Windows SmartScreen

Las primeras versiones **no cuentan con firma de código** comercial. Windows Defender SmartScreen puede mostrar una advertencia de *"Editor desconocido"* al ejecutar binarios descargados por primera vez. Puedes verificar las descargas comparando los checksums SHA-256 publicados en GitHub Releases o compilar directamente desde el código fuente.

## Contribuir y seguridad

- Consulta [CONTRIBUTING.md](CONTRIBUTING.md) antes de abrir un pull request.
- Consulta [SECURITY.md](SECURITY.md) para nuestras garantías de privacidad y reporte de vulnerabilidades.
- Revisa [CHANGELOG.md](CHANGELOG.md) y [LICENSE](LICENSE) (MIT).
