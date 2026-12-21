# SpeedIA — Optimizador y lanzador de IA local

[Read in English (README.md)](README.md)

**SpeedIA** es una aplicación de escritorio ligera y de código abierto que analiza el hardware de tu equipo, mide el rendimiento real con `llama-bench` y configura motores de inferencia local (`llama.cpp` y `Ollama`) para ejecutar modelos de forma segura y reproducible en Windows, Linux y macOS.

> **Estado:** Etapas 0–8 completadas (soporte multiplataforma Windows / Linux / macOS + Ollama añadido sobre `v0.2.0`). Incluye asistente de primer uso en 3 pasos, Modo Simple unificado (`Elegir modelo → Optimizar → Lanzar`), selección de motor `llama.cpp` u `Ollama` estrictamente en `127.0.0.1`, Modo Avanzado basado en catálogo con tooltips, Explorador de modelos, Telemetría en vivo con cero sondeo en reposo, Panel web local endurecido (`127.0.0.1`), journal de seguridad reversible por SO con bandeja del sistema y CLI (`speedia-cli`).

---

## ¿Para quién es SpeedIA?

- **Personas nuevas en IA local** que quieren saber *si un modelo GGUF cabe en su memoria*, pulsar **Optimizar** y abrir una interfaz de chat local sin memorizar flags de `llama.cpp`.
- **Usuarios avanzados** que buscan mediciones honestas con `llama-bench` frente a los valores por defecto de `llama.cpp`, transparencia total del comando generado, edición de parámetros desde catálogo, perfiles JSON compartibles y una CLI automatizable.

---

## Capturas de pantalla

> Marcadores de capturas según la Decisión D31 — consulta [`docs/img/README.md`](docs/img/README.md) para ver la lista y rutas exactas de las capturas pendientes.

- **Asistente de primer uso:** `docs/img/wizard-hardware.png`
- **Modo Simple (Explorador de modelos + Meta + Optimizar):** `docs/img/simple-mode-overview.png`
- **Resultado de Optimización y botón Lanzar / Chat:** `docs/img/simple-mode-optimize-result.png`
- **Modo Avanzado (Catálogo y tooltips):** `docs/img/advanced-catalog-tooltips.png`
- **Telemetría en vivo:** `docs/img/model-explorer-telemetry.png`
- **Panel web local (`127.0.0.1`):** `docs/img/web-panel-local.png`

---

## Instalación (Windows, Linux y macOS)

Descarga el paquete correspondiente a tu sistema operativo desde GitHub Releases y verifica su hash con `SHA256SUMS.txt`:

- **Windows x64:**
  - **Instalador NSIS (recomendado):** `SpeedIA-<version>-windows-x64-setup.exe`
  - **Instalador MSI:** `SpeedIA-<version>-windows-x64.msi`
  - **Versión portable (ZIP):** `SpeedIA-<version>-windows-x64-portable.zip` — descomprime en cualquier carpeta y conserva `portable.flag` junto a `speedia.exe` para que todos los ajustes, perfiles, cachés y motores descargados queden dentro de `./data/`.
- **Linux (`x64` / `arm64`):**
  - **AppImage:** `SpeedIA-<version>-linux-<arch>.AppImage`
  - **Paquete Debian / Ubuntu:** `SpeedIA-<version>-linux-<arch>.deb`
  - **Versión portable (`.tar.gz`):** `SpeedIA-<version>-linux-<arch>-portable.tar.gz` (usa `portable.flag` + `./data/`).
- **macOS (`arm64` / `x64`):**
  - **Imagen de disco:** `SpeedIA-<version>-macos-<arch>.dmg`
  - **Paquete `.app` comprimido:** `SpeedIA-<version>-macos-<arch>-app.tar.gz`

### Aviso de versiones sin firma (Windows SmartScreen y macOS Gatekeeper)

Las versiones comunitarias **no cuentan con firma de código ni notarización** comercial. Windows Defender SmartScreen (*"Editor desconocido"*) y macOS Gatekeeper pueden mostrar una advertencia la primera vez que ejecutes un binario descargado. Verifica siempre los archivos contra los checksums publicados en `SHA256SUMS.txt` en GitHub Releases, o compila directamente desde el código fuente.

---

## Primeros pasos (Modo Simple — 3 pasos)

Al abrir SpeedIA por primera vez, el **Asistente** de 3 pasos muestra el hardware detectado en lenguaje claro, te permite descargar `llama.cpp` (con SHA-256 visible y aceptación explícita) o elegir un `llama-server.exe` local, y añadir tu carpeta de modelos `.gguf`. Después, en **Modo Simple**:

1. **Elegir modelo** — Selecciona un modelo `.gguf` desde el **Explorador de modelos** integrado (o elige un archivo individual) para ver tamaño, cuantización, arquitectura (Denso o MoE), veredicto de memoria y alternativas ordenadas si el margen es justo o no cabe.
2. **Elegir meta y optimizar** — Elige **Rápido**, **Contexto largo** o **Ligero** y pulsa **Optimizar** para medir velocidades reales con `llama-bench` (con progreso en vivo, cancelación/reanudación y caché).
3. **Lanzar servidor** — Pulsa **Lanzar** para iniciar `llama-server` únicamente en `127.0.0.1`, revisa o copia el comando exacto generado y pulsa **Abrir interfaz de chat** para abrir el chat local en tu navegador.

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

## Funcionalidades principales en `v0.2.0`

- **Asistente inicial y Modo Simple unificado:** Resumen de hardware, descarga verificada de `llama.cpp`, Explorador de modelos integrado, advertencias de memoria con alternativas concretas, **Optimizar** en un clic y **Lanzar** con enlace directo **Abrir interfaz de chat**.
- **Modo Avanzado desde catálogo:** Cada parámetro, rango, riesgo y tooltip bilingüe nace de [`crates/speedia-core/data/param_catalog.json`](crates/speedia-core/data/param_catalog.json) (ver glosario autogenerado en [`docs/PARAMETERS.md`](docs/PARAMETERS.md)).
- **Explorador de modelos y telemetría en vivo:** Escaneo rápido por cabeceras GGUF, etiquetas `Medido` / `Parcial` / `Estimado` / `No se puede estimar` y panel colapsable de telemetría con **cero sondeo en reposo**.
- **Panel web local endurecido (`127.0.0.1`):** Opcional, desactivado por defecto, token de 32 bytes en memoria → cookie `HttpOnly; SameSite=Strict`, validación de `Host`/`Origin`/CSRF, lista cerrada de rutas con IDs opacos y eventos SSE en vivo. Ver [`docs/WEB_PANEL.md`](docs/WEB_PANEL.md).
- **Soporte multi-motor (`llama.cpp` + `Ollama`):** Cambia entre compilaciones locales/gestionadas de `llama.cpp` y una instalación local de `Ollama` tanto en la interfaz de escritorio como en `speedia-cli` (`--engine ollama`). SpeedIA configura Ollama estrictamente en `127.0.0.1` con variables de entorno `OLLAMA_*` verificadas (`OLLAMA_HOST`, `OLLAMA_CONTEXT_LENGTH`, `OLLAMA_FLASH_ATTENTION`, `OLLAMA_KV_CACHE_TYPE`, `OLLAMA_KEEP_ALIVE`, `OLLAMA_NUM_PARALLEL`, `OLLAMA_MAX_LOADED_MODELS`, `OLLAMA_NO_CLOUD`), detecta modelos locales y reporta de forma transparente los flags exclusivos de `llama.cpp` omitidos.
- **Seguridad reversible y bandeja multiplataforma (Windows, Linux, macOS):** Los cambios temporales de plan de energía (`powercfg` en Windows, `powerprofilesctl` en Linux; omitido sin `sudo` en macOS) y prioridad de proceso (`SetPriorityClass` / `nice` POSIX) se registran en `restore.json` y se revierten al detener, salir o tras un cierre inesperado; los subprocesos se contienen con Windows Job Objects o grupos de procesos Unix (`setpgid`/`killpg` + `PR_SET_PDEATHSIG` en Linux).
- **Accesible y bilingüe (`es` / `en`):** Navegación completa por teclado, foco gestionado en diálogos, resumen textual para gráficas, respeto a `prefers-reduced-motion`, contraste WCAG AA y pruebas automatizadas con `axe-core` y detección de textos fijos.

---

## Compilar, probar y empaquetar desde el código fuente

### Requisitos previos (Windows)

- **Rust** (canal estable, target `x86_64-pc-windows-msvc`, con `rustfmt` y `clippy`)
- **Microsoft C++ Build Tools** (*Desarrollo para el escritorio con C++*, MSVC y Windows 10/11 SDK)
- **Microsoft Edge WebView2 Runtime** (preinstalado en Windows 10/11)
- **Node.js** 24+ y npm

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
