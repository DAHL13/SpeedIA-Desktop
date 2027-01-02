<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/img/brand/speedia-desktop-lockup-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="docs/img/brand/speedia-desktop-lockup-light.svg" />
    <img alt="SpeedIA Desktop" src="docs/img/brand/speedia-desktop-lockup-light.svg" width="320" />
  </picture>
</p>

# SpeedIA — Optimizador y lanzador de IA local

[Read in English (README.md)](README.md)

**SpeedIA** es una aplicación de escritorio ligera y de código abierto que analiza el hardware de tu equipo, mide el rendimiento real con `llama-bench` y configura motores de inferencia local (`llama.cpp` y `Ollama`) para ejecutar modelos de forma segura y reproducible en Windows, Linux y macOS.

> **Estado:** Etapas 0–8 completadas (`v0.2.2` Beta Pública publica únicamente binarios para **Windows x64** — Decisión **D45**; **Linux y macOS son experimentales** y se compilan desde el código fuente). Incluye asistente de primer uso en 3 pasos, Modo Simple unificado (`Elegir modelo → Optimizar → Lanzar`), selección de motor `llama.cpp` u `Ollama` estrictamente en `127.0.0.1` (`llama-server` activa `--api-key` efímera por defecto — `SPD-01` — con botón **Copiar API key**, ajuste en Modo Avanzado y enlace local opt-in en 1 clic con **SpeedIA Router**), Modo Avanzado basado en catálogo con tooltips, Explorador de modelos, Telemetría en vivo con cero sondeo en reposo, Panel web local endurecido (`127.0.0.1`), journal de seguridad reversible por SO con bandeja del sistema y CLI (`speedia-cli`).

---

## ¿Para quién es SpeedIA?

- **Personas nuevas en IA local** que quieren saber *si un modelo GGUF cabe en su memoria*, pulsar **Optimizar** y abrir una interfaz de chat local sin memorizar flags de `llama.cpp`.
- **Usuarios avanzados** que buscan mediciones honestas con `llama-bench` frente a los valores por defecto de `llama.cpp`, transparencia total del comando generado, edición de parámetros desde catálogo, perfiles JSON compartibles y una CLI automatizable.

---

## Capturas de pantalla

| Asistente inicial (Claro) | Modo Simple y Explorador (Claro) |
| --- | --- |
| ![Asistente inicial de SpeedIA Desktop](docs/img/wizard-hardware.png) | ![Modo Simple de SpeedIA Desktop](docs/img/simple-mode-overview.png) |

| Resultado de Optimizar y perfiles (Oscuro) | Lanzar servidor, API key y comando verificado (Claro) |
| --- | --- |
| ![Resultado de optimización en SpeedIA Desktop](docs/img/simple-mode-optimize-result.png) | ![Paso 3 Lanzar servidor con API key y comando verificado en SpeedIA Desktop](docs/img/simple-mode-launch.png) |

| Modo Avanzado, diff y tooltips (Claro) | Seguridad del motor y puente local SpeedIA Router (Oscuro) |
| --- | --- |
| ![Modo Avanzado de SpeedIA Desktop](docs/img/advanced-catalog-tooltips.png) | ![Seguridad del motor y puente local con SpeedIA Router en SpeedIA Desktop](docs/img/engine-router-bridge.png) |

| Telemetría en vivo e historial (Oscuro) | Panel web local `127.0.0.1` (Claro) |
| --- | --- |
| ![Telemetría en vivo en SpeedIA Desktop](docs/img/model-explorer-telemetry.png) | ![Panel web local de SpeedIA Desktop](docs/img/web-panel-local.png) |

> Capturas obtenidas desde el build de producción `v0.2.2` en `ui/dist/` bajo la CSP estricta de Tauri (`style-src 'self'`) con hardware y mediciones reales de [`docs/pruebas/REPORTE_PRUEBAS_SpeedIA.md`](docs/pruebas/REPORTE_PRUEBAS_SpeedIA.md) (sin PII, con `--api-key` redactada y sin tokens activos del Panel web). Ver [`docs/img/README.md`](docs/img/README.md).

---

## Instalación (`v0.2.2` — Windows x64; Linux y macOS experimentales)

Descarga el paquete de Windows desde GitHub Releases y verifica su hash con `SHA256SUMS.txt`:

- **Windows x64 (publicado en los releases `v0.2.2` — Decisión D45):**
  - **Instalador NSIS (recomendado):** `SpeedIA-<version>-windows-x64-setup.exe`
  - **Instalador MSI:** `SpeedIA-<version>-windows-x64.msi`
  - **Versión portable (ZIP):** `SpeedIA-<version>-windows-x64-portable.zip` — descomprime en cualquier carpeta y conserva `portable.flag` junto a `speedia.exe` para que todos los ajustes, perfiles, cachés y motores descargados queden dentro de `./data/`.
  - **CLI independiente (ZIP):** `SpeedIA-<version>-windows-x64-cli.zip` — binario `speedia-cli.exe` sin ventana para scripting, planificación, benchmarks y exportación de `speedia-hw-profile` v1 (`speedia-cli hw-profile`).
- **Linux y macOS (experimentales — compilación desde el código fuente):**
  - El soporte para Linux y macOS aún no ha sido verificado en hardware real y **no se adjunta a los releases `v0.2.2` en GitHub**. Los ensayos en CI (`release.yml` con `dry_run: true`) comprueban el empaquetado para `linux-x64` (`.AppImage`, `.deb`, `-portable.tar.gz`, `-cli.tar.gz`) y `macos-arm64` (`.dmg`, `-app.tar.gz`, `-cli.tar.gz`). `linux-arm64` y `macos-x64` se compilan únicamente desde el código fuente. Consulta las instrucciones de compilación más abajo.

### Aviso de versiones sin firma (Windows SmartScreen y compilaciones locales en macOS)

Las versiones comunitarias **no cuentan con firma de código ni notarización** comercial. Windows Defender SmartScreen (*"Editor desconocido"*) puede mostrar una advertencia la primera vez que ejecutes un binario descargado (y macOS Gatekeeper puede avisar en paquetes `.app`/`.dmg` sin firmar compilados localmente). Verifica siempre los archivos contra los checksums publicados en `SHA256SUMS.txt` en GitHub Releases, o compila directamente desde el código fuente.

---

## Primeros pasos (Modo Simple — 3 pasos)

Al abrir SpeedIA por primera vez, el **Asistente** de 3 pasos muestra el hardware detectado en lenguaje claro, te permite elegir entre **`llama.cpp`** (con descarga verificada por SHA-256 y aceptación explícita, o selección de un `llama-server` local) y **`Ollama`** (instalación local, sin descargas ni apertura automática del navegador), y añadir tu carpeta de modelos `.gguf` (o ver tus modelos locales de Ollama). Después, en **Modo Simple**:

1. **Elegir modelo** — Selecciona un modelo `.gguf` desde el **Explorador de modelos** integrado (o elige un archivo individual) para ver tamaño, cuantización, arquitectura (Denso o MoE), veredicto de memoria y alternativas ordenadas si el margen es justo o no cabe. Con Ollama, elige entre los modelos locales descargados (con indicador **Estimación por tamaño**).
2. **Elegir meta y optimizar** — En `llama.cpp`, elige **Rápido**, **Contexto largo** o **Ligero** y pulsa **Optimizar** para medir velocidades reales con `llama-bench` (con progreso en vivo, cancelación/reanudación y caché). En Ollama, las tarjetas muestran solo los ajustes aplicables (`Contexto`, `KV`, `FA`).
3. **Lanzar servidor** — Pulsa **Lanzar** para iniciar `llama-server` u `ollama serve` únicamente en `127.0.0.1` y revisa o copia el comando exacto generado. Cuando **`llama.cpp`** está en marcha, pulsa **Abrir interfaz de chat**; cuando **`Ollama`** está en marcha, usa **Copiar URL de la API** y el comando `ollama run <modelo>` indicado.

Para una guía detallada, consulta [`docs/GETTING_STARTED.md`](docs/GETTING_STARTED.md).

---

## Qué mide SpeedIA y qué no

| Qué mide y verifica | Qué NO mide ni promete |
| --- | --- |
| Velocidad real de lectura (`pp512`) y generación (`tg128`) con `llama-bench` | Calidad de respuestas, razonamiento o benchmarks de precisión del modelo |
| Comparación frente a **los valores por defecto de `llama.cpp`** y frente a la heurística de SpeedIA | Mejora garantizada en todos los modelos (si los valores por defecto ya son óptimos, lo indica claramente) |
| Cota superior de memoria RAM/VRAM leyendo solo cabeceras GGUF (sin cargar los pesos) | Latencia de APIs en la nube o servidores remotos |
| CPU, RAM, `tok/s` en vivo desde `/metrics` y sensores GPU/térmicos sin permisos de administrador | Telemetría remota ni controladores de kernel con privilegios elevados |

---

## Resultados reales de pruebas (reporte honesto)

Verificación independiente con `llama-bench` documentada en [`docs/pruebas/REPORTE_PRUEBAS_SpeedIA.md`](docs/pruebas/REPORTE_PRUEBAS_SpeedIA.md) en un portátil Windows real:

- **Equipo:** AMD Ryzen 5 7530U (6N/12H), 32 GiB DDR4-3200 doble canal, GPU integrada AMD Radeon (Vulkan UMA), Windows 11 Pro (`26300`), corriente alterna (`Equilibrado`, Modern Standby)
- **Motor:** `llama.cpp b13091` (backends Vulkan + CPU)
- **Nota metodológica:** Probado desde `speedia-cli` con 3 repeticiones limpias por bloque (aún pendiente de confirmación con ronda alternada térmica); cambios `< 5 %` se consideran ruido de medición.

| Modelo | Métrica | `llama.cpp` vainilla (mediana) | SpeedIA afinado (mediana) | Cambio | ¿Mejora real? |
| --- | --- | ---: | ---: | ---: | --- |
| `Llama-3.2-3B-Instruct-Q4_K_M` (ligero, denso) | `pp512` | `126.19 t/s` | `126.48 t/s` | `+0.23 %` | **No** (< 5 %, ruido) |
| `Llama-3.2-3B-Instruct-Q4_K_M` (ligero, denso) | `tg128` | `19.75 t/s` | `20.39 t/s` | `+3.24 %` | **No** (< 5 %, ruido — por defecto ya era óptimo) |
| `gpt-oss-20b-MXFP4` (pesado, MoE) | `pp512` | `86.67 t/s` | `80.73 t/s` | `-6.85 %` | **Marginal negativo** (5–10 %) |
| `gpt-oss-20b-MXFP4` (pesado, MoE) | `tg128` | `12.40 t/s` | `13.51 t/s` | **`+8.95 %`** | **Marginal positivo** (descubrió `-ngl 0` solo CPU en iGPU) |

**Conclusión honesta:** En `Llama-3.2-3B`, los valores por defecto de `llama.cpp` ya eran óptimos y SpeedIA **no** superó el umbral de ruido. En `gpt-oss-20b` (MoE de 20B sobre GPU integrada), el autoajuste descubrió automáticamente que desactivar la descarga a iGPU (`-ngl 0`) mejoró la generación en `+8.95 %` (y `+6.67 %` en servidor POST-FIX frente a la referencia vainilla de sesión), además de acotar el contexto del servidor de forma segura a `8192` tokens.

---

## Funcionalidades principales en `v0.2.2`

- **Asistente inicial y Modo Simple unificado:** Resumen de hardware, descarga verificada de `llama.cpp`, Explorador de modelos integrado, advertencias de memoria con alternativas concretas, **Optimizar** en un clic y **Lanzar** con enlace directo **Abrir interfaz de chat**.
- **Modo Avanzado desde catálogo:** Cada parámetro, rango, riesgo y tooltip bilingüe nace de [`crates/speedia-core/data/param_catalog.json`](crates/speedia-core/data/param_catalog.json) (ver glosario autogenerado en [`docs/PARAMETERS.md`](docs/PARAMETERS.md)).
- **Explorador de modelos y telemetría en vivo:** Escaneo rápido por cabeceras GGUF, etiquetas `Medido` / `Parcial` / `Estimado` / `No se puede estimar` y panel colapsable de telemetría con **cero sondeo en reposo**.
- **Panel web local endurecido (`127.0.0.1`):** Opcional, desactivado por defecto, token de un solo uso de 32 bytes en memoria (**Generar nuevo enlace** para otras pestañas) → cookie `HttpOnly; SameSite=Strict` (expiración absoluta de 12 h), validación de `Host`/`Origin`/CSRF/`Sec-Fetch-Site`, lista cerrada de rutas con IDs opacos, eventos SSE en vivo con etiquetas explícitas `Medido`/`Parcial`/`Estimado` y control exclusivo de `llama.cpp` (ni inicia ni detiene Ollama, devolviendo `409`). Ver [`docs/WEB_PANEL.md`](docs/WEB_PANEL.md).
- **Soporte multi-motor (`llama.cpp` + `Ollama`):** Cambia entre compilaciones locales/gestionadas de `llama.cpp` y una instalación local de `Ollama` tanto en la interfaz de escritorio como en `speedia-cli` (`--engine ollama`). SpeedIA limpia las variables heredadas `OLLAMA_*` (conservando solo `OLLAMA_MODELS` si es directorio local válido), configura Ollama estrictamente en `127.0.0.1` con variables verificadas (`OLLAMA_HOST`, `OLLAMA_CONTEXT_LENGTH`, `OLLAMA_FLASH_ATTENTION`, `OLLAMA_KV_CACHE_TYPE`, `OLLAMA_KEEP_ALIVE`, `OLLAMA_NUM_PARALLEL`, `OLLAMA_MAX_LOADED_MODELS`, `OLLAMA_NO_CLOUD`), detecta modelos locales y reporta de forma transparente los flags exclusivos de `llama.cpp` omitidos.
- **Seguridad reversible y bandeja (Windows principal; Linux y macOS experimentales desde fuente):** Los cambios temporales de plan de energía (`powercfg` en Windows, `powerprofilesctl` en Linux; omitido sin `sudo` en macOS) y prioridad de proceso (`SetPriorityClass` / `nice` POSIX, con valor `Normal` por defecto sin privilegios en Linux/macOS según D44) se registran en `restore.json` y se revierten al detener, salir o tras un cierre inesperado. Los subprocesos se contienen con Windows Job Objects o grupos de procesos Unix (`setpgid`/`killpg` + `PR_SET_PDEATHSIG` en Linux; **limitación en macOS (D43):** no existe `PR_SET_PDEATHSIG`, por lo que ante un cierre forzado `SIGKILL` no se garantiza detener el proceso hijo).
- **Accesible, bilingüe (`es` / `en`) y sistema de diseño oficial:** Modos Claro y Oscuro (paleta Petróleo & Cian sobre lienzo Zinc, marca `Orbital-S` y mascota `Orbi` según `SPEEDIA_DESIGN_SYSTEM.md`), navegación completa por teclado, foco gestionado en diálogos, resumen textual para gráficas, respeto a `prefers-reduced-motion`, contraste WCAG AA en ambos temas, pruebas automatizadas con `axe-core` + detección de textos fijos y exportación en un clic de `speedia-hw-profile` v1 (`hw_profile.json` + portapapeles) para **SpeedIA Web** y **SpeedIA Router**.

---

## Compilar, probar y empaquetar desde el código fuente

### Requisitos previos

- **Todas las plataformas:** **Rust** (canal estable, con `rustfmt` y `clippy`) y **Node.js** 24+ con npm.
- **Windows:** Microsoft C++ Build Tools (*Desarrollo para el escritorio con C++*, MSVC y Windows 10/11 SDK) y Microsoft Edge WebView2 Runtime (preinstalado en Windows 10/11).
- **Linux (experimental):** `libwebkit2gtk-4.1-dev`, `build-essential`, `libxdo-dev`, `libssl-dev`, `libayatana-appindicator3-dev`, `librsvg2-dev`, `patchelf`.
- **macOS (experimental):** Xcode Command Line Tools.

### Comandos

```powershell
# 1. Instalar dependencias de la interfaz, comprobar tipos/tests/a11y y compilar frontend
cd ui
npm ci
npm run typecheck
npm run test
npm run build
npm audit --audit-level=moderate
cd ..

# 2. Comprobar formato, lints, tests, auditorías y compilar el workspace Rust
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used
cargo test --workspace
cargo build --workspace
cargo audit
cargo deny check

# 3. Ejecutar la CLI o abrir la aplicación de escritorio en modo desarrollo
cargo run -p speedia-cli -- info
cd ui
npm run tauri dev

# 4. Generar instaladores / paquetes y SHA256SUMS localmente
# Windows:
powershell -ExecutionPolicy Bypass -File scripts/package-windows.ps1
# Linux (AppImage, DEB, tarball portable):
bash ./scripts/package-linux.sh
# macOS (DMG, tarball .app):
bash ./scripts/package-macos.sh
```

---

## Documentación y políticas

- [Guía de primeros pasos (en inglés)](docs/GETTING_STARTED.md)
- [Glosario de parámetros (autogenerado desde el catálogo)](docs/PARAMETERS.md)
- [Preguntas frecuentes (FAQ)](docs/FAQ.md)
- [Guía del Panel web local](docs/WEB_PANEL.md)
- [Guía de pruebas manuales](docs/manual-testing.md)
- [Política de seguridad y modelo de amenazas del Panel web](SECURITY.md)
- [Guía para contribuir](CONTRIBUTING.md)
- [Historial de cambios (CHANGELOG)](CHANGELOG.md)
- [Licencia (MIT)](LICENSE) y [Licencias de terceros](THIRD_PARTY_LICENSES.txt)
