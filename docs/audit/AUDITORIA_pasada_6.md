# Auditoría de Seguridad y Software — Pasada 6 (Interfaz, Pipeline de Release, Documentación y Regresiones)

- **Proyecto:** SpeedIA — Local AI Tuner & Launcher
- **Commit auditado:** `38eea169544e1e1ff179b097a1182e98954a31fc` (revisión sobre worktree aislado `SpeedIA-audit`)
- **Documento de referencia:** `docs/audit/CONTEXTO_AUDITORIA_SpeedIA.md` (secciones 1 a 15)
- **Relación con auditorías anteriores:** Revisión posterior a `AUDITORIA_pasada_1.md` (`H-01`..`H-17`), `AUDITORIA_pasada_2.md` (`H2-01`..`H2-11`), `AUDITORIA_pasada_3.md` (`H3-01`..`H3-15`), `AUDITORIA_verificacion.md` (`V-01`..`V-08`), `AUDITORIA_verificacion_2.md` (`F7-01`..`F7-06`), `docs/audit/CORRECCIONES_ESTADO.md` y `docs/audit/BACKLOG_AUDITORIA.md`. No se repiten hallazgos ya cerrados o abiertos sin cambios; cuando un hallazgo nuevo incide sobre un área previamente auditada o constituye un residuo/regresión, se cita su ID original.
- **Alcance de la Pasada 6:**
  - Pipelines de CI y release (`.github/workflows/ci.yml`, `.github/workflows/release.yml`, `.github/dependabot.yml`).
  - Scripts de empaquetado multiplataforma y finales de línea (`scripts/package-windows.ps1`, `scripts/package-linux.sh`, `scripts/package-macos.sh`, `.gitattributes`).
  - Configuración y capacidades de Tauri (`src-tauri/tauri.conf.json`, `src-tauri/capabilities/default.json`, `src-tauri/build.rs`).
  - Interfaz de usuario completa (`ui/src/`, `ui/package.json`, `ui/vite.config.ts`, `ui/index.html`, accesibilidad, i18n y pruebas `Accessibility.test.tsx`, `hardcodedStrings.test.ts`, `catalog.test.ts`).
  - Dependencias y licencias (`Cargo.toml`, `Cargo.lock`, `deny.toml`, `THIRD_PARTY_LICENSES.txt`, `ui/package-lock.json`, uso de `axe-core`, cambios desde `5e36408`).
  - Documentación (`README.md`, `README.es.md`, `SECURITY.md`, `CONTRIBUTING.md`, `CHANGELOG.md`, `docs/WEB_PANEL.md`, `docs/GETTING_STARTED.md`, `docs/FAQ.md`, `docs/PARAMETERS.md`, `docs/manual-testing.md`, `docs/img/README.md`).
  - Verificación de regresiones en `crates/` y `src-tauri/` respecto a las fases 1 a 8 (`CORRECCIONES_ESTADO.md`) e invariantes originales **1 a 12** más invariantes **24, 25 y 26**.
  - Mantenibilidad y duplicación de lógica crítica/seguridad entre CLI, app de escritorio, panel web y plataformas.
- **Fuera de alcance:** Análisis interno profundo del servidor HTTP/SSE del panel web y del cliente/adaptador Ollama/Unix en sí mismos (cubiertos por las Pasadas 4 y 5), salvo en sus contratos con la UI, la documentación, el pipeline y la verificación de regresiones.

---

## 1. Resumen ejecutivo

| Severidad | Cantidad | Hallazgos |
| --- | ---: | --- |
| **Crítica** | 0 | — |
| **Alta** | 0 | — |
| **Media** | 6 | `H6-01`, `H6-02`, `H6-03`, `H6-04`, `H6-05`, `H6-06` |
| **Baja** | 3 | `H6-07`, `H6-08`, `H6-09` |
| **Informativa** | 1 | `H6-10` |
| **Total** | **10** | — |

### Síntesis general

La base de código en `38eea16` mantiene íntegras la mayoría de las defensas críticas introducidas en las fases 1 a 8:
- **Seguridad del frontend y Tauri:** Cero usos de `dangerouslySetInnerHTML`, `innerHTML`, `eval`, `document.write` o `window.open`; CSP estricta (`default-src 'none'`, sin `'unsafe-inline'`); capacidades Tauri mínimas (`core:event:allow-listen`, `core:event:allow-unlisten`); `isSafeLoopbackEndpoint` aplicado en los enlaces de chat y URL de Ollama; flujo de descarga verificada por SHA-256 y aceptación explícita respetado en `FirstRunWizard`, `SimpleModePanel` y `EnginePanel` (respaldado por `verify_engine_execution_allowed` en Rust).
- **Licencias y cadena de suministro de dependencias:** `THIRD_PARTY_LICENSES.txt` cubre los **522/522** crates externos presentes en `Cargo.lock` y las **7/7** dependencias de producción npm; `axe-core` está estrictamente restringido a `devDependencies` y a `Accessibility.test.tsx`; `cargo deny check` y `cargo audit --no-fetch` pasan con cero vulnerabilidades.
- **Controles básicos del pipeline de release:** Todas las acciones de `.github/workflows/ci.yml` y `.github/workflows/release.yml` están fijadas por SHA-1 completo de 40 caracteres, `permissions: {}` en raíz, `persist-credentials: false`, sin interpolaciones `${{ ... }}` dentro de bloques `run:`, y el job `publish-release` depende de los tres sistemas (`needs: [package-windows, package-linux, package-macos]`), impidiendo publicaciones parciales si falla una plataforma.

Sin embargo, el análisis exhaustivo revela **6 hallazgos de severidad Media** y **3 de severidad Baja** que deben corregirse antes de etiquetar una release pública `v0.2.0` multiplataforma:
1. **Pipeline de release (`H6-01`) y empaquetado (`H6-06`):** `release.yml` omite los gates de seguridad/lint (`cargo audit`, `cargo deny`, `npm audit`, `cargo clippy -D clippy::unwrap_used`), reutiliza cachés mutables (`Swatinem/rust-cache`), no comprueba cobertura 1:1 ni colisiones de archivos al fusionar artefactos en `publish-release`, y **carece de modo `dry-run`** para ensayar empaquetado en Linux/macOS antes de publicar. En los scripts, el fallback inseguro de versión (`H2-09`) se replicó a Linux y macOS, `package-windows.ps1` corrompe los backticks de `README-PORTABLE.txt`, `package-macos.sh` no desactiva AppleDouble (`COPYFILE_DISABLE=1`) y `tauri.conf.json` fija `"deb": { "depends": [] }`.
2. **Regresión en validación de parámetros con Ollama (`H6-02`):** `build_ollama_env` y `start_ollama_engine_blocking` nunca invocan `config.validate_parameters()`, reabriendo parcialmente `H-01` (Invariante 8) para valores fuera de rango (`threads`, `ctx_size`, `batch_size`, `gpu_layers`).
3. **Incoherencias de selección de motor tras introducir Ollama (`H6-03`):** El botón **Iniciar** de la bandeja (`tray.rs`) y el botón **Reiniciar** (`SimpleModePanel`/`AdvancedParamsPanel`/`restart_engine`) relanzan el último motor ejecutado en lugar del motor preferido tras cambiar entre `llama.cpp` y `Ollama`; `pick_ollama_binary` no notifica el cambio al panel web; en Modo Avanzado `ModelExplorerPanel` y `TunerPanel` siguen activos con Ollama; y `POST /api/engine/start` presenta una ventana TOCTOU respecto a la guarda de motor.
4. **Accesibilidad real en la UI (`H6-04`):** `FirstRunWizard` tiene una trampa de foco rota (escapa con `Shift+Tab` al abrirse y pierde el foco al cambiar de paso sin `inert` en el fondo), los tooltips de `AdvancedParamsPanel` incumplen WCAG 2.1 SC 1.4.13 (*Dismissable* y *Hoverable*), y faltan anuncios `aria-live` en confirmaciones de copiado y cambios de estado — fallos invisibles para `Accessibility.test.tsx`.
5. **Documentación desalineada y sobrepromesas (`H6-05`):** `README.md`/`README.es.md`/`GETTING_STARTED.md` publicitan Linux (`x64`/`arm64`) y macOS (`arm64`/`x64`) como plataformas de primer nivel sin advertir su estado experimental ni que `linux-arm64`/`macos-x64` no se compilan; `CHANGELOG.md` deja toda la Etapa 8 en `## [Unreleased]`, por lo que las notas publicadas de `v0.2.0` la omitirían; `SECURITY.md` contradice la implementación en tres detalles técnicos (`303` vs `302`, `Content-Type` en `stop`, cabeceras en `503`); y `docs/manual-testing.md` mantiene un flag eliminado (`--accept`).
6. **Honestidad de cifras en panel web (`H6-07`), cadenas acopladas a Windows en Linux/macOS (`H6-08`) y mantenibilidad/duplicación (`H6-09`).**

---

## 2. Hallazgos detallados

### `H6-01` — Pipeline de release (`.github/workflows/release.yml`): ausencia de gates de seguridad/lint, verificación incompleta de artefactos en `publish-release`, cachés mutables y falta de modo `dry-run`

- **Severidad:** Media
- **Archivo y línea:**
  - `.github/workflows/release.yml:16-18` (`concurrency.group`)
  - `.github/workflows/release.yml:75, 87-95, 211, 236-243, 298, 323-330` (cachés mutables y `clippy` instalado sin ejecutarse)
  - `.github/workflows/release.yml:354-446` (`publish-release`: fusión de artefactos, `sha256sum -c`, verificación tardía de release existente)
  - Contraste: `.github/workflows/ci.yml:55-78, 121-125`
- **Referencia previa:** `H2-03`, `H2-09` (`AUDITORIA_pasada_2.md`, `CORRECCIONES_ESTADO.md`).
- **Qué ocurre y evidencia:**
  Aunque `release.yml` aplica correctamente controles fundamentales (todas las acciones fijadas por SHA-1 de 40 caracteres: `actions/checkout@3d3c42e5...`, `actions/setup-node@8fccf151...`, `dtolnay/rust-toolchain@e3de266d...`, `Swatinem/rust-cache@d1527c8f...`, `actions/upload-artifact@cf430e03...`, `actions/download-artifact@37930b1c...`; `permissions: {}` a nivel raíz con `contents: read` en los 3 jobs de build y `contents: write` solo en `publish-release`; `persist-credentials: false`; variables por `env:` sin `${{ ... }}` en `run:`; validación SemVer estricta; `--verify-tag` sin `--clobber`; bloqueo por `needs: [package-windows, package-linux, package-macos]` que evita publicar una release parcial si falla algún SO), presenta cinco debilidades relevantes:

  1. **Sin detección de colisiones ni verificación de cobertura 1:1 en `publish-release` (`.github/workflows/release.yml:418-446`):**
     ```bash
     for os_dir in release-staging/windows release-staging/linux release-staging/macos; do
       for f in "$os_dir"/*; do
         base="$(basename "$f")"
         if [[ "$base" == SHA256SUMS*.txt ]]; then
           continue
         fi
         mv "$f" "release-staging/artifacts/$base"
       done
     done
     ...
     (cd release-staging/artifacts && sha256sum -c SHA256SUMS.txt)
     files=(release-staging/artifacts/*)
     gh release create "$TAG_NAME" "${files[@]}" ...
     ```
     - `mv` sobrescribe silenciosamente si dos jobs producen el mismo nombre de archivo (no usa `test ! -e` ni `mv -n`).
     - `sha256sum -c SHA256SUMS.txt` valida solo los archivos listados en `SHA256SUMS.txt`, **no** verifica que todo archivo presente en `release-staging/artifacts/*` aparezca en `SHA256SUMS.txt`. Un artefacto extra o no listado se subiría igualmente a GitHub Releases sin estar cubierto por el manifiesto de hashes.
     - Además, los ficheros `SHA256SUMS*.txt` viajan dentro de los mismos artefactos descargados (`download-artifact`) sin contrastar su hash contra `outputs` inmutables emitidos por los jobs de compilación ni generar atestaciones de procedencia (`actions/attest-build-provenance`).
  2. **Omisión de los gates de seguridad y lint antes de publicar (`.github/workflows/release.yml:87-95, 236-243, 323-330`):** Los tres jobs de empaquetado instalan `components: clippy` pero **nunca ejecutan** `cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used`, `cargo fmt --all -- --check`, `cargo audit`, `cargo deny check` ni `npm audit --audit-level=moderate`. Si se etiqueta directamente un commit que no pasó por `ci.yml` (o aparece una vulnerabilidad nueva en RustSec/npm entre el último PR y la etiqueta), `release.yml` publica binarios sin auditoría de dependencias ni verificación de `unwrap_used`.
  3. **Uso de cachés mutables compartidos en builds de release (`.github/workflows/release.yml:75, 90, 211, 239, 298, 326`):** Los tres jobs de release restauran cachés (`Swatinem/rust-cache` y `cache: npm`), permitiendo que artefactos compilados en ramas de PR o ejecuciones previas contaminen el `target/` de los binarios publicados (riesgo de envenenamiento de caché y pérdida de reproducibilidad).
  4. **Inconsistencia menor en `concurrency.group` y fallo tardío si la release ya existe (`.github/workflows/release.yml:17, 406`):** `concurrency.group` usa `inputs.tag` sin `trim()` (mientras `resolve_tag` sí hace `Trim()`), por lo que dos ejecuciones manuales con espacios en blanco podrían solaparse; además, `gh release view "$TAG_NAME"` se ejecuta solo en `publish-release` (después de 20–40 minutos compilando los tres sistemas).
  5. **Ausencia total de modo `dry-run` (ensayo sin publicación):** Actualmente **no existe ninguna forma en `release.yml` de ensayar el empaquetado multiplataforma (Windows + Linux + macOS) sin publicar una release real**. `workflow_dispatch` exige un tag existente (`ref: refs/tags/...`) y siempre ejecuta `publish-release` creando una release pública no-draft. Dado que el empaquetado de Linux y macOS aún no se ha ejecutado en runners reales (`CONTEXTO` §10), forzar la creación de un tag `v0.2.0` para probar los scripts introduce alto riesgo de publicar o abortar tags prematuramente.

- **Cómo explotarlo o en qué condiciones falla:**
  - Si un job de empaquetado genera un archivo auxiliar inesperado dentro de `dist/release/` que no entra en `SHA256SUMS-*.txt`, `publish-release` pasa `sha256sum -c` y publica ese archivo sin checksum.
  - Si se crea un tag `v0.2.0` tras publicarse un advisory en RustSec o npm, `release.yml` construye y publica sin fallar.
  - Para probar por primera vez `package-linux.sh` y `package-macos.sh` en GitHub Actions, el mantenedor se ve obligado a empujar un tag real `v*` o editar el workflow, porque no hay `dry_run`.
- **Recomendación concreta:**
  1. Añadir un input `dry_run` (tipo `boolean`, valor por defecto `true` en `workflow_dispatch`) y un input opcional `ref` (solo válido cuando `dry_run == true`) o un job/condición `if: ${{ inputs.dry_run != true }}` sobre `publish-release` (con un job alternativo `verify-release-staging` que descargue, fusione y ejecute `sha256sum -c` sin llamar a `gh release create`, dejando el bundle unificado como artefacto descargable de acciones para inspección manual). Como opción adicional, soportar `--draft` para releases previas a verificación final.
  2. Añadir un job previo `preflight-and-security` (antes o en paralelo a los builds, como `needs:` de `publish-release`) que verifique: existencia previa de la release (`gh release view`), `cargo fmt --check`, `cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used`, `cargo audit`, `cargo deny check` y `npm audit --audit-level=moderate`.
  3. Eliminar `Swatinem/rust-cache` de `release.yml` para garantizar compilaciones limpias desde fuente.
  4. En `publish-release`: emitir el SHA-256 de cada `SHA256SUMS-<os>.txt` como `output` del job de compilación y verificarlo tras `download-artifact`; fallar ante nombres duplicados (`if [[ -e "release-staging/artifacts/$base" ]]; then exit 1; fi`); y validar igualdad exacta de conjuntos entre los nombres listados en `SHA256SUMS.txt` y `release-staging/artifacts/*` (excluyendo `SHA256SUMS.txt`).

---

### `H6-02` — Regresión de validación de parámetros del catálogo en el backend Ollama (`H-01` / Invariante 8)

- **Severidad:** Media
- **Archivo y línea:**
  - `crates/speedia-engine/src/ollama.rs:205-373` (`build_ollama_env`)
  - `src-tauri/src/lib.rs:1270-1291` (`preview_ollama_command_for_state`)
  - `src-tauri/src/lib.rs:1899-1968` (`start_ollama_engine_blocking`)
  - `crates/speedia-cli/src/main.rs:1766-1955` (`handle_run_ollama_command`)
  - Contraste (`llama.cpp`): `src-tauri/src/lib.rs:2004` (`config.validate()`), `crates/speedia-core/src/config.rs` (`EngineConfig::validate_parameters`)
- **Referencia previa:** `H-01` (`AUDITORIA_pasada_1.md`), `V-06` (`AUDITORIA_verificacion.md`) — Invariante 8 (*Entradas no confiables*).
- **Qué ocurre y evidencia:**
  Para `llama.cpp`, `start_engine_blocking` (`src-tauri/src/lib.rs:2004`) invoca `config.validate()`, que aplica `validate_parameters()` con los rangos estrictos del catálogo (`threads` en `1..=256`, `gpu_layers` en `0..=999`, `ctx_size` en `128..=1_048_576`, `batch_size` en `1..=16_384`, `ubatch_size` en `1..=16_384`, `n_cpu_moe` en `0..=256`, sintaxis de `override_tensors`).

  Sin embargo, en la ruta nueva de **Ollama** añadida en la Etapa 8, ni `build_ollama_env` (`ollama.rs:205-373`), ni `start_ollama_engine_blocking` (`src-tauri/src/lib.rs:1899-1968`), ni `preview_ollama_command_for_state` (`src-tauri/src/lib.rs:1270-1291`), ni `handle_run_ollama_command` (`crates/speedia-cli/src/main.rs:1766-1955`) invocan `config.validate_parameters()`. En `build_ollama_env`:
  ```rust
  if let Some(ctx) = config.ctx_size {
      if ctx == 0 {
          return Err(EngineError::InvalidConfig(
              "ctx_size must be greater than 0".to_owned(),
          ));
      }
      env_vars.push(("OLLAMA_CONTEXT_LENGTH".to_owned(), ctx.to_string()));
  }
  ...
  let request_options = OllamaModelOptions {
      num_ctx: config.ctx_size,
      num_thread: config.threads,
      num_gpu: config.gpu_layers,
      num_batch: config.batch_size,
  };
  ```
  Únicamente se rechazan `host != "127.0.0.1"`, `port == 0`, `ctx_size == Some(0)` e `idle_timeout_secs == Some(0)`. No hay límite mínimo ni máximo sobre `ctx_size`, `threads`, `gpu_layers` ni `batch_size` (incluso `threads: Some(0)`, `batch_size: Some(0)`, `ctx_size: Some(4_294_967_295)` o `gpu_layers: Some(u32::MAX)` son aceptados sin error).
- **Cómo explotarlo o en qué condiciones falla:**
  - Mediante IPC (`start_ollama_engine` / `preview_ollama_command`), un perfil importado/editado manualmente o `speedia-cli run --engine ollama --ctx 999999999 --threads 0 --batch-size 0`, SpeedIA acepta la configuración, exporta `OLLAMA_CONTEXT_LENGTH=999999999` y envía `{"options": {"num_ctx": 999999999, "num_thread": 0, "num_batch": 0}}` a `POST /api/generate`, pudiendo provocar fallos de reserva de memoria (OOM) en el demonio de Ollama o comportamiento errático, rompiendo la paridad de validación garantizada por `H-01`.
- **Recomendación concreta:**
  Invocar `config.validate_parameters()?` al inicio de `build_ollama_env` (o validar explícitamente con las mismas cotas del catálogo todos los parámetros que consume Ollama: `ctx_size`, `threads`, `gpu_layers`, `batch_size`, además de `validate_parameters()` completo para evitar propagar valores inválidos en `EngineConfig`), y añadir pruebas unitarias en `crates/speedia-engine/src/ollama.rs` verificando el rechazo de `threads = 0`, `threads = 257`, `ctx_size = 64`, `ctx_size = 2_000_000`, `batch_size = 0` y `gpu_layers = 1000`.

---

### `H6-03` — Incoherencia de selección de motor en Bandeja, botón Reiniciar, Modo Avanzado y Panel Web tras integrar Ollama

- **Severidad:** Media
- **Archivo y línea:**
  - `src-tauri/src/tray.rs:650-675` (`TRAY_ID_TOGGLE_ENGINE`)
  - `src-tauri/src/lib.rs:2080-2098` (`restart_engine`), `1555-1589` (`pick_ollama_binary`), `1375-1415` (`switch_profile_from_tray`), `2266-2340` (`set_active_profile`), `2575-2600` (`launch_with_profile_for_state`)
  - `ui/src/components/SimpleModePanel.tsx:1118-1126`, `ui/src/components/AdvancedParamsPanel.tsx:644-652`
  - `ui/src/App.tsx:1794-1812, 2422-2435`
  - `src-tauri/src/web_panel/server.rs:1150-1275` (`validate_web_panel_start_engine`, `handle_post_engine_start`, `handle_post_engine_stop`)
- **Referencia previa:** `UX-04`, `UX-05` (`CORRECCIONES_FASE_8_ux.md`), Invariante 26.
- **Qué ocurre y evidencia:**
  Tras añadir el segundo motor (`Ollama`) junto a `llama.cpp`, varias rutas de control siguen asumiendo el último motor ejecutado en memoria o `llama.cpp` sin contrastar `settings.active_engine_kind`:

  1. **Bandeja del sistema (`src-tauri/src/tray.rs:665-670`):** Cuando el motor está detenido y el usuario pulsa **Iniciar motor** en el menú de la bandeja:
     ```rust
     } else if state.manager.restart().is_err()
         && !crate::launch_active_profile_from_tray(&handle)
     ```
     `manager.restart()` relanza incondicionalmente la última configuración guardada en `ManagerState` (`last_start`), **ignorando si el usuario cambió `settings.active_engine_kind` a `Ollama` o a `llama.cpp` después de detener el motor anterior**.
  2. **Botón Reiniciar en la UI (`SimpleModePanel.tsx:1118-1126`, `AdvancedParamsPanel.tsx:644-652`, `lib.rs:2080-2098`):** El botón **Reiniciar** permanece habilitado siempre que `!snapshot?.binary_path` sea falso (`disabled={busyAction || !snapshot?.binary_path}`), aunque el usuario haya cambiado de motor (`llama.cpp` -> `Ollama` o viceversa) tras detener el motor previo. Al pulsarlo, `restart_engine` relanza el motor antiguo y **no sincroniza `settings.active_engine_kind`**.
  3. **`pick_ollama_binary` no notifica al Panel Web (`src-tauri/src/lib.rs:1572-1587`):** A diferencia de `set_engine_kind_for_state` (`lib.rs:1257-1259`), `pick_ollama_binary` persiste `settings.active_engine_kind = EngineKind::Ollama` sin llamar a `temp_state.web_panel.broadcast_engine_status(&temp_state.manager.snapshot())`. Las pestañas abiertas del Panel Web siguen viendo `preferred_engine_kind = "llama_cpp"` (y el botón **Iniciar** habilitado) hasta que el usuario recargue manualmente o haya otro evento.
  4. **Modo Avanzado con Ollama activo (`ui/src/App.tsx:1794-1812, 2422-2435`):** Mientras que `SimpleModePanel` oculta correctamente el explorador GGUF y el autotuner cuando `engineKind === "ollama"` (`UX-04`), en Modo Avanzado `ModelExplorerPanel` (con botones **Optimizar** y **Iniciar** que llaman a `launchWithProfile` -> sobrescribe silenciosamente `active_engine_kind = LlamaCpp` y detiene cualquier Ollama en marcha) y `TunerPanel` siguen renderizados y operativos aunque Ollama sea el motor seleccionado.
  5. **Ventana TOCTOU y política de `stop` en el Panel Web (`src-tauri/src/web_panel/server.rs:1203-1220, 1244-1275`):** En `handle_post_engine_start`, `validate_web_panel_start_engine` comprueba `settings.active_engine_kind` y `manager.snapshot()` **fuera** del bloqueo del ciclo de vida del motor (`manager.lifecycle_lock`) y antes de `launch_with_profile_for_state`. Si el usuario en escritorio cambia a Ollama o inicia Ollama en ese intervalo, la petición web prosigue, llama a `start_engine_blocking`, sobrescribe `active_engine_kind = LlamaCpp` y detiene Ollama. Además, `handle_post_engine_stop` (`server.rs:1244-1275`) llama directamente a `manager.stop()` sin comprobar si el motor en ejecución es Ollama (mientras que la Invariante 26 enuncia que *"El panel web nunca inicia ni detiene un motor que no sea el esperado según la preferencia activa"*, aunque D34 documenta el bloqueo solo para `POST /api/engine/start`).
  6. **Paridad menor de prioridad en perfil `Lightweight` (`lib.rs:1375-1391, 2301-2332` vs `2577-2593`):** `launch_with_profile_for_state` aplica `ProcessPriority::Normal` si el reporte cacheado del perfil `builtin:lightweight` lo recomienda, pero `switch_profile_from_tray` y `set_active_profile(apply_to_running = true)` omiten esa lógica al reiniciar el motor en caliente.

- **Cómo explotarlo o en qué condiciones falla:**
  - Escenario reproducible 1: Ejecutar `llama.cpp`, detenerlo, cambiar al motor `Ollama` en Modo Simple y pulsar **Reiniciar** (o **Iniciar motor** desde la bandeja). SpeedIA arranca `llama-server` en lugar de `ollama serve`, contradiciendo el motor seleccionado.
  - Escenario reproducible 2: Abrir el Panel Web con `llama.cpp` seleccionado, elegir un binario de Ollama mediante **Examinar ejecutable de Ollama** en la app de escritorio (`pick_ollama_binary`). El Panel Web no recibe el evento SSE de cambio de `preferred_engine_kind` y mantiene el botón **Iniciar** habilitado hasta que el servidor lo rechace con HTTP `409`.
  - Escenario reproducible 3: Con Ollama seleccionado en Modo Avanzado y en ejecución, pulsar **Iniciar** en una tarjeta del `ModelExplorerPanel`; SpeedIA detiene Ollama y arranca `llama.cpp` sin advertencia de cambio de motor.
- **Recomendación concreta:**
  1. En `tray.rs:665` y `restart_engine` (`lib.rs:2080`), comprobar que `manager.snapshot().engine_kind == settings.active_engine_kind` antes de llamar a `manager.restart*()` (en la bandeja, pasar a `launch_active_profile_from_tray` si el motor cambió; en la UI, deshabilitar **Reiniciar** cuando `snapshot.engine_kind !== engineKind`).
  2. Emitir `temp_state.web_panel.broadcast_engine_status(&temp_state.manager.snapshot())` al final de `pick_ollama_binary` (y al cambiar de motor dentro de `start_engine_blocking` / `start_ollama_engine_blocking` si cambia `active_engine_kind`).
  3. En Modo Avanzado (`App.tsx`), ocultar o mostrar una nota explícita en `ModelExplorerPanel` y `TunerPanel` cuando `engineKind === "ollama"` (coherente con `UX-04`), o solicitar confirmación antes de cambiar de motor.
  4. Mover/repetir la comprobación de `validate_web_panel_start_engine` bajo la sección crítica del `EngineManager` (p. ej. un flag `require_llama_cpp_preference` en `launch_with_profile_for_state` / `EngineManager`) y definir explícitamente si `POST /api/engine/stop` debe rechazar con `409` detener Ollama para alinear por completo D34 con el texto literal de la Invariante 26.

---

### `H6-04` — Brechas de accesibilidad real no detectadas por `Accessibility.test.tsx`: trampa de foco rota en `FirstRunWizard`, tooltips no conformes con WCAG 1.4.13 y falta de anuncios ARIA dinámicos

- **Severidad:** Media
- **Archivo y línea:**
  - `ui/src/components/FirstRunWizard.tsx:89-123, 234-244`
  - `ui/src/App.tsx:1405-1444, 1446-1710`
  - `ui/src/components/AdvancedParamsPanel.tsx:456-471` y `ui/src/App.css:1239-1287`
  - `ui/src/components/Accessibility.test.tsx:44-52, 544-574, 779-821`
  - `ui/src/components/SimpleModePanel.tsx:271-285, 1147-1166`, `ui/src/components/WebPanelSettingsPanel.tsx:90-100`, `ui/src/components/TunerPanel.tsx:290-306`
- **Referencia previa:** `H3-14` (`AUDITORIA_pasada_3.md`), `V-07` (`AUDITORIA_verificacion.md`).
- **Qué ocurre y evidencia:**
  Aunque la suite `Accessibility.test.tsx` ejecuta `axe-core` sobre los componentes aislados y verifica contrastes sobre una tabla estática de tokens, una revisión manual del DOM y de los manejadores de teclado detecta cuatro problemas reales de accesibilidad que las pruebas actuales no cubren:

  1. **Trampa de foco rota y pérdida de foco al navegar pasos en `FirstRunWizard` (`FirstRunWizard.tsx:89-123`, `App.tsx:1446-1710`):**
     ```tsx
     useEffect(() => {
       if (!open) return;
       setStep(1);
       const prevFocus = document.activeElement as HTMLElement | null;
       dialogRef.current?.focus();
       ...
       if (ev.shiftKey && document.activeElement === first) {
         ev.preventDefault();
         last.focus();
       } else if (!ev.shiftKey && document.activeElement === last) {
         ev.preventDefault();
         first.focus();
       }
     }, [open, onSkip]);
     ```
     - Al abrir el diálogo, el foco se coloca en `dialogRef.current` (`tabIndex={-1}`), **no** en `first` (`focusables[0]`). Si el usuario pulsa `Shift+Tab` inmediatamente, `document.activeElement === first` es `false`, no se ejecuta `ev.preventDefault()`, y el foco escapa del modal hacia el fondo de `<App />` porque `App.tsx` nunca marca `<header>` ni `<main>` con `inert` ni `aria-hidden="true"` mientras `wizardOpen` es `true`.
     - Al pulsar **Siguiente** (`step 1 -> 2` o `2 -> 3`), el botón que tenía el foco se desmonta y el efecto no depende de `[step]` ni mueve el foco al diálogo o al título del nuevo paso; el foco cae a `document.body`, y la siguiente pulsación de `Tab` entra en los controles del fondo detrás del backdrop.
     - Adicionalmente, los indicadores de paso `<li className="wizard-step-pill active">` (`FirstRunWizard.tsx:234-244`) no incluyen `aria-current="step"`.
  2. **Tooltips de `AdvancedParamsPanel` no conformes con WCAG 2.1 SC 1.4.13 (*Content on Hover or Focus*) (`AdvancedParamsPanel.tsx:456-471`, `App.css:1267-1287`):**
     - **No descartables con teclado (*Dismissable*):** El popover depende únicamente de `:hover` y `:focus-within` en CSS (`App.css:1284-1287`) sin ningún manejador de tecla `Escape`. Un usuario de teclado o baja visión no puede cerrar el tooltip sin mover el foco fuera del botón.
     - **No pasables con el puntero (*Hoverable*):** `top: calc(100% + 0.35rem)` (`App.css:1270`) crea un hueco de `0.35rem` entre el botón y el popover; al desplazar el ratón hacia el texto del tooltip para leerlo o ampliarlo, `:hover` se pierde y el tooltip desaparece.
     - **Duplicación de lectura para lectores de pantalla:** El botón tiene simultáneamente `title={param.description[lang]}` (tooltip nativo duplicado), `aria-describedby={descId}` (que apunta al párrafo visible debajo del control) y un `<span role="tooltip">` hermano con exactamente el mismo texto y sin `id` referenciado.
  3. **Falta de anuncios ARIA dinámicos (`aria-live` / `role="status"`) y enlace de salto ausente:**
     - Las confirmaciones transitorias de copiado al portapapeles (`SimpleModePanel`, `FirstRunWizard`, `WebPanelSettingsPanel`, `AdvancedParamsPanel`), el estado de cancelación en `TunerPanel` y los cambios de estado del motor (`Stopped` -> `Starting` -> `Running`) se reflejan únicamente cambiando la etiqueta visual del botón o badge, sin región `aria-live="polite"` que avise al lector de pantalla.
     - La vista no autenticada del Panel Web (`App.tsx:1405-1444`, estado `web_unauthenticated`) omite el `<a className="skip-link" href="#main-content">` que sí existe en el resto de vistas (`App.tsx:1447`).
  4. **Puntos ciegos de `Accessibility.test.tsx`:**
     - Renderiza `FirstRunWizard` de forma aislada (sin `<App />` detrás), nunca simula `Tab`/`Shift+Tab` ni verifica `document.activeElement` al cambiar de paso.
     - Desactiva la regla `color-contrast` de `axe-core` (`Accessibility.test.tsx:49`) y su prueba manual de contraste (`779-821`) no comprueba fondos compuestos semitransparentes (`--accent-bg`, `--warn-bg`, `--err-bg`), el borde `--border-control` ni `#c084fc`/`#f4bf75`. *(Nota positiva: se calcularon manualmente los ratios WCAG compuestos reales en `App.css` y todos cumplen WCAG AA `>= 4.5:1` en texto y `>= 3.0:1` en controles; el mínimo hallado es `.badge-err` sobre `.profile-card-active` con `4.56:1`, y `--border-control` sobre `--surface-alt` con `3.48:1`.)*

- **Cómo explotarlo o en qué condiciones falla:**
  - Un usuario que navega solo con teclado abre el asistente de primer uso, pulsa `Shift+Tab` (o avanza del paso 1 al paso 2 y pulsa `Tab`) y acaba activando botones del panel principal ocultos tras el fondo semitransparente del modal.
  - Un usuario con magnificador de pantalla intenta mover el cursor sobre el tooltip de un parámetro en Modo Avanzado y el popover se cierra al cruzar el margen de `0.35rem`, o no puede cerrarlo con `Escape` cuando tapa el control inferior.
- **Recomendación concreta:**
  1. En `App.tsx`, aplicar el atributo `inert` (o envolver `<header>` y `<main>` en un contenedor con `inert={wizardOpen}` y `aria-hidden={wizardOpen || undefined}`) cuando el asistente esté abierto.
  2. En `FirstRunWizard.tsx`: en el manejador `Tab`, si `!dialogRef.current.contains(document.activeElement)` o `document.activeElement === dialogRef.current`, redirigir `Shift+Tab` a `last` y `Tab` a `first`; añadir un `useEffect` dependiente de `[open, step]` que mueva el foco al encabezado del paso (`tabIndex={-1}`) o a `dialogRef.current`; y añadir `aria-current={step === N ? "step" : undefined}` a los elementos `<li>` de la barra de pasos.
  3. En `AdvancedParamsPanel.tsx` / `App.css`: eliminar `title={...}` redundante, cerrar el hueco de hover usando un pseudo-elemento puente o `padding-top` dentro del contenedor posicionado, gestionar cierre por tecla `Escape` con estado/clase en el componente y referenciar el tooltip con `id` único (o usar únicamente `aria-describedby={descId}` si el texto ya está visible debajo).
  4. Añadir una región `<div className="sr-only" role="status" aria-live="polite">` para anunciar acciones de copiado y transiciones de estado del motor, añadir `.skip-link` en la vista `web_unauthenticated`, y ampliar `Accessibility.test.tsx` con pruebas reales de teclado (`Tab`/`Shift+Tab` + cambio de paso) sobre `FirstRunWizard` montado junto a elementos enfocables externos.

---

### `H6-05` — Discrepancias, sobrepromesas y contradicciones en la documentación frente al código real

- **Severidad:** Media
- **Archivo y línea:**
  - `README.md:5-7, 30-53, 83-94, 107-116` y `README.es.md:5-7, 30-53, 83-94, 107-116`
  - `CHANGELOG.md:9-23` frente a `.github/workflows/release.yml:125-134`
  - `SECURITY.md:8-12, 29, 34-42, 47` frente a `src-tauri/src/web_panel/server.rs:640-650, 940, 1244-1275`
  - `docs/GETTING_STARTED.md:10-14, 24-27`
  - `docs/WEB_PANEL.md:40`
  - `docs/FAQ.md:71-92`
  - `docs/manual-testing.md:25, 107, 143`
  - `CONTRIBUTING.md:17`
- **Qué ocurre y evidencia:**
  Al contrastar línea por línea toda la documentación pública con el código en `38eea16`, aparecen contradicciones directas y sobrepromesas relevantes:

  1. **Sobrepromesa de soporte Linux/macOS y arquitecturas que no se construyen (`README.md:30-45`, `README.es.md:30-45`, `docs/GETTING_STARTED.md:10-14`):**
     - Los tres documentos presentan Windows, Linux (`x64` / `arm64`) y macOS (`arm64` / `x64`) en igualdad de condiciones sin advertir que **Linux y macOS son experimentales y no han sido verificados en hardware real** (`CONTEXTO_AUDITORIA_SpeedIA.md` §10).
     - Además, anuncian paquetes `linux-arm64` y `macos-x64` que `.github/workflows/release.yml` **no construye** (`ubuntu-latest` compila solo `x64` y `macos-latest` compila solo `arm64`, coincidiendo con `deny.toml:5-9`).
  2. **Notas de release de `v0.2.0` incompletas por desfase en `CHANGELOG.md` (`CHANGELOG.md:9-23` vs `release.yml:125-134`):**
     - Toda la Etapa 8 (Linux, macOS, Ollama) está bajo `## [Unreleased]` (`CHANGELOG.md:9-19`), mientras que `## [0.2.0]` (`21-51`) ya contiene las correcciones de Fase 8 sobre Ollama (`UX-01`..`UX-05`) y `README.md:83-94` lista Linux/macOS/Ollama dentro de `Core Features in v0.2.0`. Como `release.yml:128` extrae estrictamente la sección `^## \[$escapedVer\]`, etiquetar `v0.2.0` publicaría notas de release sin la Etapa 8 pero con correcciones que dependen de ella.
  3. **Contradicciones técnicas verificables en `SECURITY.md`:**
     - `SECURITY.md:29` afirma que `GET /?t=<token>` devuelve `303 See Other`; el código real (`src-tauri/src/web_panel/server.rs:940`) devuelve `StatusCode::FOUND` (**`302 Found`**).
     - `SECURITY.md:34-40` afirma que *todas* las peticiones `POST` requieren `Content-Type: application/json`; en realidad solo `handle_post_engine_start` (`server.rs:1157`) llama a `validate_json_content_type`, mientras que `handle_post_engine_stop` (`server.rs:1244-1275`) lo omite deliberadamente para aceptar cuerpos vacíos.
     - `SECURITY.md:42` afirma que *cada respuesta* incluye `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`, `Referrer-Policy: no-referrer` y CSP; la respuesta `503 Service Unavailable` por saturación de conexiones (`server.rs:640-650`) envía únicamente `Cache-Control: no-store`.
     - `SECURITY.md:8-12` menciona solo `llama-server` y descargas de `ggml-org/llama.cpp`, omitiendo `Ollama` en `127.0.0.1`, las consultas HTTP locales en loopback (`/health`, `/slots`, `/metrics`, `/api/*`), y describiendo los ajustes reversibles del SO como exclusivos de Windows (`Temporary Windows adjustments`).
  4. **Guías y comandos obsoletos o rotos:**
     - `docs/manual-testing.md:25` indica ejecutar `speedia-cli.exe engine download --backend vulkan --accept`: el flag `--accept` fue **eliminado en `H2-01`** (ahora `clap` rechaza ese comando con error de argumento desconocido). Además, `docs/manual-testing.md:107, 143` sigue referenciando paquetes `0.1.0` y no incluye pruebas manuales para las etapas 5–8 ni Linux/macOS/Ollama.
     - `README.md:47-53` y `README.es.md:47-53` (Quick Start) omiten la elección de `Ollama` en el asistente, mencionan solo `llama-server.exe` y asumen incondicionalmente el botón **Open Chat UI**.
     - `README.md:107-116` y `README.es.md:107-116` listan prerrequisitos de compilación solo para Windows (MSVC/WebView2) sin documentar dependencias de Linux (`libwebkit2gtk-4.1-dev`, `patchelf`, etc.) ni macOS (Xcode CLT).
     - `docs/FAQ.md:71-92` describe SmartScreen (sin Gatekeeper), red (omitiendo Ollama y loopback), telemetría, `--mlock` y recuperación de `restore.json` solo para Windows; `docs/WEB_PANEL.md:40` dice *"Changing Windows safety settings"*; `CONTRIBUTING.md:17` dice *"(`llama.cpp`, later `Ollama`)"* cuando Ollama ya está implementado.
     - `README.md:19-28` enlaza 6 rutas de capturas (`docs/img/*.png`) que todavía no existen en el repositorio (solo existen como placeholders descritos en `docs/img/README.md`).

- **Cómo explotarlo o en qué condiciones falla:**
  - Usuarios de Linux ARM64 o macOS Intel buscan en GitHub Releases instaladores prometidos en el README que no existen; usuarios de Linux/macOS confían en soporte estable sin aviso de estado experimental.
  - Quien ejecute el plan de pruebas manuales (`docs/manual-testing.md:25`) recibe un error inmediato de CLI.
  - Auditores o usuarios de seguridad que verifiquen `SECURITY.md` contra el tráfico HTTP real del Panel Web observan discrepancias en códigos HTTP (`302` vs `303`), `Content-Type` en `stop` y cabeceras en `503`.
- **Recomendación concreta:**
  1. Etiquetar explícitamente Linux y macOS como **experimentales / en validación comunitaria** en `README.md`, `README.es.md` y `docs/GETTING_STARTED.md`, y listar únicamente las arquitecturas realmente publicadas por `release.yml` (`windows-x64`, `linux-x64`, `macos-arm64`), indicando que `linux-arm64` y `macos-x64` requieren compilación desde fuente.
  2. Consolidar los cambios de Etapa 8 en `## [0.2.0]` (o separar versión `0.3.0`) antes de crear la etiqueta para que `release.yml` genere notas coherentes.
  3. Actualizar `SECURITY.md` para reflejar con precisión: `302 Found` (o cambiar `server.rs:940` a `StatusCode::SEE_OTHER` para cumplir la documentación), matizar `Content-Type: application/json` en `POST /api/engine/start` vs cuerpo vacío en `POST /api/engine/stop`, incluir cabeceras de seguridad en el `503` (o documentar la excepción), y añadir Ollama + controles reversibles multiplataforma.
  4. Corregir `docs/manual-testing.md:25` eliminando `--accept` y añadiendo el paso explícito `engine accept --id ...`, actualizar `README` Quick Start / Prerequisites, `docs/FAQ.md`, `docs/WEB_PANEL.md` y `CONTRIBUTING.md`.

---

### `H6-06` — Scripts de empaquetado (`package-windows.ps1`, `package-linux.sh`, `package-macos.sh`) y `tauri.conf.json`: fallback inseguro de versión replicado en Linux/macOS, corrupción de backticks en `README-PORTABLE.txt`, metadatos AppleDouble y `"depends": []` en `.deb`

- **Severidad:** Media
- **Archivo y línea:**
  - `scripts/package-windows.ps1:86-101, 121-150`
  - `scripts/package-linux.sh:10-20, 78-145`
  - `scripts/package-macos.sh:10-20, 74-120`
  - `src-tauri/tauri.conf.json:10-13, 63-67`
- **Referencia previa:** `H2-09` (`AUDITORIA_pasada_2.md`, `BACKLOG_AUDITORIA.md`).
- **Qué ocurre y evidencia:**
  Se verificaron positivamente `.gitattributes` (`*.sh text eol=lf` cumplido tanto en índice como en árbol de trabajo con modo `100755`), `set -euo pipefail`, entrecomillado seguro de variables de ruta en ambos `.sh`, limpieza de directorios temporales/staging, inclusión de `LICENSE` y `THIRD_PARTY_LICENSES.txt`, y ausencia de secretos o binarios de prueba en los artefactos. No obstante, existen cinco defectos de empaquetado:

  1. **Fallback de emparejamiento de versión (`H2-09`) replicado a Linux y macOS (`package-linux.sh:109-116, 125-132`, `package-macos.sh:77-84, 91-96`):**
     Igual que en `package-windows.ps1:121-145` (marcado como diferido en `BACKLOG_AUDITORIA.md`), los nuevos scripts caen a seleccionar cualquier único `.AppImage`/`.deb`/`.dmg` presente en `target/release/bundle/` si ningún archivo coincide con `*$VERSION*`, pudiendo renombrar silenciosamente un paquete antiguo de otra versión como `SpeedIA-$VERSION-...` en builds locales. Además, `package-macos.sh:91-96` nunca verifica `CFBundleShortVersionString` en el `.app` ni compara `$VERSION` contra `tauri.conf.json` al ejecutarse localmente.
  2. **Corrupción silenciosa de backticks en `README-PORTABLE.txt` (`scripts/package-windows.ps1:86-100`):**
     `$PortableReadme = @" ... "@` es un *here-string* con comillas dobles en PowerShell, donde el carácter backtick (`` ` ``) actúa como carácter de escape. En consecuencia, todas las comillas invertidas de `` `portable.flag` ``, `` `speedia.exe` ``, `` `./data/` `` y `` `SHA256SUMS.txt` `` se eliminan silenciosamente al generar el archivo (si hubiera una letra de escape como `` `n `` o `` `t `` tras el backtick, insertaría saltos de línea o tabulaciones).
  3. **Metadatos no deterministas / AppleDouble en tarballs (`package-macos.sh:115`, `package-linux.sh:98`):**
     - `package-macos.sh:115` ejecuta BSD `tar -C "$DIST_ROOT/staging" -czf ...` sin `COPYFILE_DISABLE=1`, lo que empaqueta archivos ocultos `._*` y atributos extendidos de macOS dentro del `.tar.gz`.
     - `package-linux.sh:98` empaqueta sin normalizar permisos de ficheros no ejecutables (`chmod 644` sobre `LICENSE`, `THIRD_PARTY_LICENSES.txt`, `README-PORTABLE.txt`, `portable.flag`) ni propietario (`--owner=0 --group=0`), filtrando el UID/GID del usuario/runner en el archivo.
  4. **`"deb": { "depends": [] }` explícito en `src-tauri/tauri.conf.json:66`:**
     Fijar un array vacío `"depends": []` en lugar de omitir la clave o declarar dependencias mínimas implica en `tauri-bundler` (Tauri v2) el riesgo de anular la resolución/lista por defecto de dependencias compartidas en el paquete `.deb` (`libwebkit2gtk-4.1-0`, `libgtk-3-0`, `libayatana-appindicator3-1`), provocando que el `.deb` se instale sin arrastrar WebKitGTK en sistemas Debian/Ubuntu limpios. *(Al no disponer de entorno Linux nativo, el contenido final del campo `Depends:` generado por `tauri-bundler` se marca como No determinable estáticamente y debe comprobarse con `dpkg-deb -I`.)*
  5. **Validación menor de CLI y `--skip-ui-build`:** En `package-linux.sh:10-16` y `package-macos.sh:10-16`, pasar `--version` o `--bundles` sin argumento posterior falla con error crudo de `shift 2` bajo `set -u`, y `--bundles ""` se acepta sin generar bundles antes de fallar; además, `--skip-ui-build` evita el `npm run build` manual del script, pero `tauri build` vuelve a ejecutar `beforeBuildCommand` (`npm run build`, `tauri.conf.json:10-13`) salvo que se pase `--no-bundle` o se anule la configuración, duplicando la compilación de la UI en CI.

- **Cómo explotarlo o en qué condiciones falla:**
  - En una compilación local incremental tras subir versión de `0.1.2` a `0.2.0`, un bundle viejo en `target/release/bundle/` puede reempaquetarse y firmarse en `SHA256SUMS` bajo el nombre `0.2.0`.
  - El `.deb` generado con `"depends": []` puede fallar al arrancar en Ubuntu/Debian recién instalados por falta de `libwebkit2gtk-4.1-0`.
  - El archivo `.tar.gz` de macOS incluye ficheros basura `._SpeedIA.app` al descomprimirse fuera de macOS.
- **Recomendación concreta:**
  1. Eliminar el fallback de archivo único sin coincidencia de versión en `package-windows.ps1`, `package-linux.sh` y `package-macos.sh`, y comprobar que `$VERSION` coincide con `src-tauri/tauri.conf.json` al inicio de los tres scripts (y `Info.plist` en macOS).
  2. En `package-windows.ps1:86`, usar *here-string* literal `@' ... '@` con `.Replace('__VERSION__', $Version)` (o escapar `` `` ``) para preservar los backticks.
  3. En `package-macos.sh:115`, anteponer `COPYFILE_DISABLE=1 tar --no-xattrs -C ...` (verificando soporte de flags en BSD tar del runner) y en `package-linux.sh:98` normalizar `chmod 644` en textos y usar `--owner=0 --group=0` en GNU tar.
  4. Eliminar `"depends": []` de `src-tauri/tauri.conf.json:66` (o verificar mediante `dpkg-deb -I` en Linux que las dependencias de `webkit2gtk-4.1` y `appindicator3` se resuelven automáticamente) y validar presencia de argumentos antes de `shift 2` en los scripts `.sh`.

---

### `H6-07` — Etiquetado incompleto de cifras de velocidad en el Panel Web (`WebPanelView.tsx`) y pérdida del indicador de caché parcial (`Invariante 24`)

- **Severidad:** Baja
- **Archivo y línea:**
  - `ui/src/components/WebPanelView.tsx:390-399`
  - `ui/src/i18n/locales/en.json:793` y `ui/src/i18n/locales/es.json:793`
  - `src-tauri/src/web_panel/server.rs:1045-1089` (`handle_get_profiles`)
- **Qué ocurre y evidencia:**
  Mientras que `ModelExplorerPanel` y `SimpleModePanel` etiquetan explícitamente cada cifra de rendimiento como **Medido**, **Parcial**, **Estimado** o **No estimable** (cumpliendo la Invariante 24 y `UX-04`), el selector de perfiles en `WebPanelView.tsx:390-399` renderiza únicamente:
  ```tsx
  {p.bench_tg_tps !== null
    ? t("webPanel.profileOptionSpeed", {
        name: getProfileTitle(p),
        prefix: p.is_estimated ? "~" : "",
        tg: formatTokensPerSec(p.bench_tg_tps),
      })
    : getProfileTitle(p)}
  ```
  donde `webPanel.profileOptionSpeed` es `"{{name}} ({{prefix}}{{tg}} tok/s)"` (`en.json:793`, `es.json:793`). Solo se antepone una virgulilla `~` cuando `is_estimated` es `true`, sin indicar explícitamente la palabra **Medido** ni **Estimado**. Asimismo, `handle_get_profiles` (`server.rs:1045-1089`) omite `catalog.partial_cache` en `WebProfilesResponse`, perdiendo la distinción entre medición completa y medición parcial de caché en el Panel Web.
- **Cómo explotarlo o en qué condiciones falla:**
  Un usuario no técnico en el Panel Web ve `Fast (~24.5 tok/s)` o `Fast (24.5 tok/s)` sin una etiqueta clara que distinga un benchmark real de `llama-bench` frente a una estimación analítica o una optimización parcial.
- **Recomendación concreta:**
  Incluir el estado explícito en `webPanel.profileOptionSpeed` (p. ej. `"{{name}} ({{tg}} tok/s — {{badge}})"` con `"Medido"` / `"Estimado"` / `"Parcial"`) y propagar `partial_cache` (o un campo `speed_source`) desde `handle_get_profiles` hacia `WebPanelView`.

---

### `H6-08` — Cadenas acopladas a "Windows" / `powercfg` / `llama-server.exe` en Linux/macOS y errores crudos sin localizar ni sanitizar en vistas de la UI (`i18n`)

- **Severidad:** Baja
- **Archivo y línea:**
  - `crates/speedia-platform/src/safety.rs:577, 647, 932, 1149`
  - `ui/src/i18n/locales/en.json:14, 94, 188, 294, 297, 314, 330, 341, 371, 377, 393, 708` (y equivalentes en `es.json`)
  - `ui/src/components/TunerPanel.tsx:303`, `ui/src/App.tsx:1873`
  - `ui/src/components/ModelExplorerPanel.tsx:244`, `ui/src/components/WebPanelSettingsPanel.tsx:142`
  - `ui/src/components/FirstRunWizard.tsx:526-594`, `ui/src/components/SimpleModePanel.tsx:480-565`
  - `ui/src/api/webTransport.ts:26`
  - `ui/src/i18n/hardcodedStrings.test.ts`
- **Referencia previa:** `H2-10` (`AUDITORIA_pasada_2.md`), `H3-15` (`AUDITORIA_pasada_3.md`, `BACKLOG_AUDITORIA.md`).
- **Qué ocurre y evidencia:**
  1. **Mensajes hardcodeados a Windows ejecutándose en Linux/macOS (`crates/speedia-platform/src/safety.rs:577, 647, 932, 1149`):**
     En modo *dry-run*, el log común multiplataforma de `SystemGuard` escribe literalmente `"[dry-run] Would journal original plan '{}' ({}) and run powercfg /setactive {} ({})"` (`577`) y `"Dry-run mode active: simulated system changes without modifying Windows or writing restore.json."` (`647`, y análogos en `932` y `1149`), incluso en **Linux** (donde el backend real es `powerprofilesctl`, nunca `powercfg`) y en **macOS**.
  2. **Catálogos `en.json`/`es.json` acoplados a Windows en UI multiplataforma:** Al menos 12 claves (`en.json:14, 94, 188, 294, 297, 314, 330, 341, 371, 377, 393, 708`) siguen mencionando explícitamente `"Windows"`, `"llama-server.exe"`, `"C:\\models\\..."` o `"ACPI"` cuando la aplicación corre en Linux o macOS.
  3. **Errores crudos y metadatos de API sin `formatUserError` ni `sanitizeDisplayText`:**
     - `TunerPanel.tsx:303` renderiza `{snapshot.error}` y `App.tsx:1873` renderiza `{hardware.message}` directamente en el DOM **sin `sanitizeDisplayText` ni `formatUserError`** (posible inyección de caracteres BiDi/de control desde nombres de ruta/modelo o mensajes del sistema, y texto exclusivamente en inglés).
     - `ModelExplorerPanel.tsx:244` y `WebPanelSettingsPanel.tsx:142` aplican `sanitizeDisplayText(...)` pero omiten `formatUserError(...)`, mostrando cadenas crudas en inglés del backend al usuario en español.
     - `FirstRunWizard.tsx:526-594` (y `SimpleModePanel.tsx:480-565`) renderizan `releases.tag`, `opt.asset_name` y `companion_asset.asset_name` (procedentes de la API de GitHub) sin `sanitizeDisplayText`, y `FirstRunWizard.tsx:580-585` no muestra `engine.missingSha256Warning` cuando el que carece de SHA-256 es únicamente el `companion_asset` (aunque el botón de descarga sí permanece correctamente deshabilitado).
  4. **Límites de `hardcodedStrings.test.ts`:** La prueba analiza únicamente texto JSX y 4 atributos dentro de archivos `.tsx`, por lo que no detecta cadenas visibles en `.ts` (p. ej. `webTransport.ts:26`: `` `HTTP ${resp.status}` ``) ni textos crudos procedentes de Rust inyectados vía `{variable}`.

- **Cómo explotarlo o en qué condiciones falla:**
  - Un usuario en Linux activa *dry-run* de seguridad del sistema y ve instrucciones que mencionan `powercfg /setactive` y `"sin modificar Windows"`, generando confusión sobre qué va a tocar realmente SpeedIA.
  - Un usuario en idioma español ve errores técnicos crudos en inglés en el Explorador de Modelos, el Autotuner o los ajustes del Panel Web.
- **Recomendación concreta:**
  1. Sustituir en `safety.rs` las referencias fijas a `"Windows"` / `powercfg` por mensajes neutrales de sistema operativo (o dependientes de `Platform::os_label()` / comando real).
  2. Neutralizar en `en.json`/`es.json` las cadenas genéricas de seguridad del sistema, rutas de ejemplo y nombre de binario (p. ej. `llama-server` o adaptar según plataforma detectada en `AppInfo`).
  3. Aplicar `formatUserError(..., t)` (que internamente sanitiza) en `TunerPanel.tsx:303`, `App.tsx:1873`, `ModelExplorerPanel.tsx:244` y `WebPanelSettingsPanel.tsx:142`; envolver `releases.tag` / `asset_name` con `sanitizeDisplayText`; y mostrar `missingSha256Warning` también cuando `selectedReleaseAsset.companion_asset && !selectedReleaseAsset.companion_asset.sha256`.

---

### `H6-09` — Mantenibilidad y duplicación de lógica crítica/seguridad entre CLI, Tauri, Panel Web y adaptadores de plataforma

- **Severidad:** Baja
- **Archivo y línea:**
  - Archivos monolíticos principales (líneas exactas verificadas en `38eea16`):
    - `crates/speedia-core/src/tuner.rs`: **7.402 líneas**
    - `src-tauri/src/lib.rs`: **6.023 líneas**
    - `crates/speedia-cli/src/main.rs`: **4.616 líneas**
    - `ui/src/App.tsx`: **2.534 líneas**
    - `crates/speedia-engine/src/download.rs`: **2.481 líneas**
    - `crates/speedia-platform/src/safety.rs`: **2.241 líneas**
    - `crates/speedia-core/src/models.rs`: **2.168 líneas**
    - `crates/speedia-core/src/planner.rs`: **2.157 líneas**
    - `crates/speedia-platform/src/windows.rs`: **2.020 líneas**
    - `crates/speedia-core/src/gguf.rs`: **1.968 líneas**
    - `crates/speedia-engine/src/manager.rs`: **1.929 líneas**
    - `ui/src/components/SimpleModePanel.tsx`: **1.299 líneas**
  - Duplicación concreta de lógica crítica/seguridad:
    - `crates/speedia-cli/src/main.rs:1766-2049` (`handle_run_ollama_command`) vs `2050-2320` (`handle_run_command`), además de `main.rs:612-613` (`--compare-log` con `fs::read_to_string` sin cota) y `main.rs:1229-1297` (`ProfileCommand::Export`/`Import` sin las guardas de ruta del IPC).
    - `crates/speedia-platform/src/windows.rs:482-555`, `linux.rs:672-745`, `macos.rs:507-580` (`read_bounded_pipe` + `run_command_with_timeout` triplicados).
    - `crates/speedia-engine/src/manager.rs:922, 1808-1885` vs `telemetry.rs:324-328` y `ollama.rs:778-782` (clientes HTTP loopback divergentes).
    - `ui/src/components/FirstRunWizard.tsx:460-600`, `SimpleModePanel.tsx:390-570`, `EnginePanel.tsx:350-510` (flujo de descarga/SHA-256/aceptación triplicado).
    - `src-tauri/src/lib.rs:2054, 2177, 3742, 3751` (2 comandos IPC registrados pero nunca invocados por la UI: `start_engine` y `run_startup_recovery`).
- **Qué ocurre y evidencia:**
  El crecimiento acumulado de las Etapas 0–8 ha concentrado más de 35.000 líneas en 12 archivos y ha provocado duplicaciones reales que ya están causando divergencias de seguridad y funcionalidad:
  1. **Clientes HTTP loopback sin paridad de endurecimiento:** `telemetry.rs:326` y `ollama.rs:780` desactivan redirecciones (`Policy::none()`) y limitan el tamaño de respuesta leída. En contraste, `manager.rs:922, 1808, 1858` crean clientes `reqwest` **sin `Policy::none()`** y llaman a `resp.text()` (`1828`) y `resp.json::<serde_json::Value>()` (`1876`) **sin límite de bytes** sobre `/health` y `/slots`. Si un servicio distinto o malicioso escucha temporalmente en el puerto loopback antes/después de un reinicio, podría devolver una redirección o una respuesta de varios cientos de MiB.
  2. **CLI `run` duplicado entre `llama.cpp` y `Ollama`:** ~150 líneas repetidas (overrides, `InstanceLock`, `SystemGuard`, recuperación de arranque, hilo Tokio para `Ctrl+C`, bucle de sondeo), lo que contribuyó a omitir `validate_parameters()` en la rama de Ollama (`H6-02`). Además, `speedia-cli plan --compare-log` (`main.rs:613`) usa `std::fs::read_to_string(&log_path)` sin límite de tamaño de archivo (a diferencia del resto de lectores acotados del proyecto).
  3. **Triplicación de subprocesos acotados en `speedia-platform`:** `read_bounded_pipe` y `run_command_with_timeout` están copiados casi textualmente en `windows.rs`, `linux.rs` y `macos.rs`, dificultando aplicar futuros parches de seguridad en un único lugar.
  4. **Triplicación de la UI de descarga/aceptación:** La pequeña divergencia observada en `H6-08` (aviso de SHA-256 faltante en `companion_asset`) proviene directamente de mantener tres copias separadas de esa tarjeta en `FirstRunWizard.tsx`, `SimpleModePanel.tsx` y `EnginePanel.tsx`.
  5. **Superficie IPC innecesaria:** De los **58** comandos registrados en `tauri::generate_handler!` (`src-tauri/src/lib.rs:3722-3781`), `start_engine` (`2054`) y `run_startup_recovery` (`2177`) no tienen ningún invocador en `ui/src/api/tauriTransport.ts`.
- **Cómo explotarlo o en qué condiciones falla:**
  - Un servidor HTTP local inesperado en el puerto configurado para `llama-server` puede redirigir el cliente de `/health` o `/slots` (`manager.rs`) o agotar memoria con un cuerpo gigante.
  - Pasar un archivo de log de varios GiB a `speedia-cli plan --compare-log` agota la memoria del proceso CLI.
  - Cada corrección futura en descarga verificada, ejecución de comandos acotados o lanzamiento de motor debe replicarse manualmente en 2–3 sitios, incrementando el riesgo de regresiones parciales.
- **Recomendación concreta:**
  1. Unificar la creación del cliente HTTP loopback (`Policy::none()`, `no_proxy()`, lectura acotada por bytes) en un helper compartido dentro de `speedia-engine` y usarlo en `manager.rs`, `telemetry.rs` y `ollama.rs`.
  2. Extraer `read_bounded_pipe` y `run_command_with_timeout` a un módulo interno `crates/speedia-platform/src/process.rs`.
  3. Acotar la lectura en `speedia-cli plan --compare-log` (p. ej. `<= 8 MiB`), refactorizar el esqueleto común de `handle_run_command` / `handle_run_ollama_command`, extraer el componente reutilizable `<EngineDownloadAcceptCard />` en `ui/src/components/`, evaluar la retirada de los comandos IPC sin uso (`start_engine`, `run_startup_recovery`), y dividir progresivamente `src-tauri/src/lib.rs`, `crates/speedia-core/src/tuner.rs` y `crates/speedia-cli/src/main.rs` en submódulos por dominio.

---

### `H6-10` — Auditoría de dependencias, `deny.toml` y licencias tras Etapas 7 y 8

- **Severidad:** Informativa
- **Archivo y línea:**
  - `Cargo.toml`, `src-tauri/Cargo.toml`, `Cargo.lock`
  - `deny.toml:5-9, 17-19, 36`
  - `THIRD_PARTY_LICENSES.txt`
  - `ui/package.json`, `ui/package-lock.json`, `ui/src/components/Accessibility.test.tsx:5`
- **Referencia previa:** `H2-11` (`AUDITORIA_pasada_2.md`), `V-08` (`AUDITORIA_verificacion.md`).
- **Qué ocurre y evidencia:**
  1. **Altas y bajas desde `5e36408` hasta `38eea16`:**
     - **Rust directas añadidas (9 crates + 1 plugin Tauri + feature):** `bytes`, `getrandom`, `http`, `http-body`, `http-body-util`, `hyper`, `hyper-util`, `libc`, `subtle`, `tauri-plugin-single-instance` (en `src-tauri/Cargo.toml`) y feature `net` de `tokio` (+29 crates nuevos en `Cargo.lock`, alcanzando **522** pares `(nombre, versión)` externos).
     - **npm:** Se eliminó `@tauri-apps/plugin-dialog` de `dependencies` (los diálogos de archivo corren íntegramente en Rust) y se añadieron `axe-core ^4.14.1` (licencia `MPL-2.0`), `@testing-library/react`, `@testing-library/user-event`, `@testing-library/jest-dom` y `jsdom` exclusivamente en `devDependencies`.
  2. **Aislamiento de `axe-core`:** Se verificó que `axe-core` solo se importa en `ui/src/components/Accessibility.test.tsx:5` y jamás entra en el bundle de producción de `ui/dist` (sin implicaciones de copyleft débil MPL-2.0 en los binarios distribuidos).
  3. **Cobertura completa de `THIRD_PARTY_LICENSES.txt`:** Verificación programática sobre `Cargo.lock` y `ui/package-lock.json`: **0 crates faltantes de 522** en Rust y **7/7 dependencias de producción npm** documentadas en la Sección 4 (`@tauri-apps/api`, `html-parse-stringify`, `i18next`, `react`, `react-dom`, `react-i18next`, `scheduler`).
  4. **Configuración de `deny.toml` y estado de `cargo audit`:**
     - `ignore = []`, `yanked = "warn"`, `wildcards = "deny"` (`allow-wildcard-paths = true` solo para crates internos por ruta), `sources` limitado estrictamente a `crates.io` (`unknown-git = "deny"`).
     - `unmaintained = "workspace"` (`deny.toml:17`) exime deliberadamente las dependencias transitivas no mantenidas (como los bindings GTK3 de Tauri 2 en Linux).
     - Ejecución local de solo lectura de `cargo deny check`: **pasa** (`advisories ok, bans ok, licenses ok, sources ok`), con un único aviso menor: `warning[license-not-encountered]` en `"CDLA-Permissive-2.0"` (`deny.toml:36`).
     - Ejecución local de solo lectura de `cargo audit --no-fetch`: **0 vulnerabilidades** (sobre 1.640 advisories), con 4 avisos de tipo `unmaintained` en transitivas (`chrono 0.4.45` `RUSTSEC-2026-0543`, `zbus_names 4.3.5` `RUSTSEC-2026-0371`, `zvariant 5.15.1` `RUSTSEC-2026-0370`, `zvariant_derive 5.15.1` `RUSTSEC-2026-0372`).
     - `deny.toml:5-9` fija los 3 targets que construye `release.yml` (`x86_64-pc-windows-msvc`, `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`).
- **Recomendación concreta:**
  Retirar `"CDLA-Permissive-2.0"` de `deny.toml:36` si ya no existe ninguna dependencia que la requiera para eliminar el warning de `cargo deny check`, mantener `cargo audit` + `cargo deny check` + `npm audit` también en `release.yml` (ver `H6-01`), y seguir vigilando las transitivas `unmaintained` al actualizar Tauri 2.

---

## 3. Evaluación invariante por invariante (Sección 7 de `CONTEXTO_AUDITORIA_SpeedIA.md`)

A continuación se evalúan **todas las invariantes originales (1 a 12)** para comprobación de regresiones y las invariantes aplicables a la Pasada 6 (**24, 25 y 26**).

| # | Invariante | Estado | Hallazgos / Evidencia clave |
| --- | --- | --- | --- |
| **1** | **Reversibilidad** | **Cumple** *(Linux/macOS nativo: No determinable)* | `crates/speedia-platform/src/safety.rs` (`apply_for_engine_start`, `restore_all`), `crates/speedia-core/src/restore.rs`. Toda modificación temporal se registra atómicamente en `restore.json` antes de aplicarse y se revierte al parar/salir. |
| **2** | **Restauración tras fallo** | **Cumple** *(Linux/macOS nativo: No determinable)* | `crates/speedia-platform/src/safety.rs` (`recover_on_startup`), `src-tauri/src/lib.rs` (arranque), `crates/speedia-cli/src/main.rs:1921` (`run_startup_recovery_if_applicable`). Valida PID + marca temporal de creación del proceso antes de revertir entradas pendientes. |
| **3** | **Sin procesos huérfanos** | **Cumple parcialmente / Con salvedades** | Windows: Job Object con `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` + `CREATE_SUSPENDED` (`crates/speedia-engine/src/job_object.rs:249-289`). Linux: `setpgid(0,0)` + `PR_SET_PDEATHSIG` en hilo permanente (`job_object.rs:94-157`, pendiente de prueba nativa). **macOS carece de `PR_SET_PDEATHSIG`** (`job_object.rs:101, 126-129`), por lo que ante `SIGKILL`/crash abrupto en macOS los procesos hijos (`llama-server` / `ollama serve`) pueden quedar huérfanos hasta cierre manual. |
| **4** | **Solo local (`127.0.0.1`)** | **Cumple** | `llama-server` (`config.rs`, `manager.rs`), `Ollama` (`ollama.rs:216-221, 241-244`, `OLLAMA_HOST=127.0.0.1:<port>`, `OLLAMA_NO_CLOUD=1`) y Panel Web (`web_panel/server.rs`, `web_panel/security.rs`) rechazan cualquier host distinto de `127.0.0.1` (`0.0.0.0`, `localhost`, `::1`, IPs LAN). |
| **5** | **Sin telemetría** | **Cumple** | Sin SDKs ni envíos salientes de analítica. Todas las llamadas `reqwest` externas están acotadas a descargas solicitadas por el usuario desde `ggml-org/llama.cpp` (`crates/speedia-engine/src/download.rs`) con allowlist HTTPS de GitHub. La UI no hace peticiones externas (`tauri.conf.json:29`, `connect-src 'self' ipc: http://ipc.localhost`). |
| **6** | **Sin ejecución no confirmada** | **Cumple** | `FirstRunWizard.tsx:487-496, 551-594`, `SimpleModePanel.tsx:467-476`, `EnginePanel.tsx:401-410` muestran el SHA-256 (y companion) y deshabilitan la descarga si falta SHA-256 y la aceptación sin marcar el checkbox explícito. En backend, `crates/speedia-engine/src/discovery.rs:514-628` (`resolve_active_server_binary` y `verify_engine_execution_allowed`) bloquea cualquier ejecución de binario gestionado sin `accepted_by_user == true` (fail-closed incluso si se apunta vía ruta personalizada o manifiesto corrupto). |
| **7** | **Argumentos seguros** | **Cumple** | Todas las invocaciones `Command::new(...)` en `crates/` y `src-tauri/` pasan argumentos estructurados (`args([...])`) sin invocar `cmd /C`, `sh -c` ni PowerShell. Los comandos de vista previa solo se muestran como texto escapado para lectura/copia. |
| **8** | **Entradas no confiables** | **Cumple parcialmente / Con salvedades** | **Regresión en `H6-02`:** `build_ollama_env` (`ollama.rs:205-373`) y `start_ollama_engine_blocking` (`lib.rs:1899-1968`) no aplican `config.validate_parameters()` (rangos del catálogo). Adicionalmente (`H6-09`): `manager.rs:922, 1808-1885` lee `/health` y `/slots` sin `Policy::none()` ni cota de bytes, y `speedia-cli plan --compare-log` (`main.rs:613`) usa `fs::read_to_string` sin límite. El resto de parsers (`gguf.rs`, `models.rs`, `download.rs`, `web_panel/server.rs`, IPC de `llama.cpp`) mantienen límites y defensas sólidas. |
| **9** | **Prioridad acotada (nunca `REALTIME`)** | **Cumple** | `ProcessPriority` solo admite `Normal`, `AboveNormal`, `High`. Windows (`windows.rs:379, 625`) usa hasta `HIGH_PRIORITY_CLASS` (nunca `REALTIME_PRIORITY_CLASS`). Linux y macOS (`linux.rs:200-220, 880-886`, `macos.rs:499, 624-626`) mapean a `nice` `0`, `-5`, `-10` (nunca `-20` ni políticas RT `SCHED_FIFO`/`SCHED_RR`). |
| **10** | **Degradación segura** | **Cumple** | Campos de hardware/telemetría modelados con `Detected<T>`, fallback automático de `--mlock`, ausencia de plan de alto rendimiento reportada sin crear planes ni fallar, macOS `pmset` degradado a `Unsupported` sin pedir `sudo`, conservación en memoria de esquemas más nuevos (`E6-01`) y aislamiento de errores en escaneo GGUF. |
| **11** | **Un motor activo a la vez** | **Cumple** | `EngineManager` mantiene una única instancia controlada bajo `lifecycle_lock` y detiene el motor previo antes de iniciar otro; `InstanceLock` impide lanzamientos concurrentes; Ollama se lanza con `OLLAMA_NUM_PARALLEL=1` y `OLLAMA_MAX_LOADED_MODELS=1` (`ollama.rs:307-308`). *(Nota: `H6-03` puede relanzar el motor equivocado desde bandeja/reinicio, pero sigue manteniendo como máximo un motor activo a la vez.)* |
| **12** | **Muestreo acotado** | **Cumple** | `TelemetrySampler` (`crates/speedia-engine/src/telemetry.rs:367`) bloquea en `Condvar::wait` indefinido con cero sondeo cuando está inactivo (panel cerrado, sin clientes SSE y sin motor activo); en activo muestrea cada `1.5 s` con historial circular de 300 puntos. *(Matiz menor: en `WebPanelView.tsx:78, 157, 576`, colapsar la tarjeta de telemetría dentro de una pestaña web con SSE abierto no cierra el SSE, acorde con `docs/WEB_PANEL.md:50`, y cerrar la pestaña o rotar el token sí devuelve el contador SSE a 0.)* |
| **24** | **Honestidad de las cifras** | **Cumple parcialmente / Con salvedades** | En `ModelExplorerPanel`, `SimpleModePanel` y `ModelSizeGuidance` (`UX-04`), las velocidades y ajustes de memoria se distinguen con rigor (`Medido`, `Parcial`, `Estimado`, `No estimable`, `Estimación por tamaño`, `No se puede determinar`, sin estimaciones de velocidad en GPU dedicada ni nombres de modelos). **Salvedad (`H6-07`):** El selector de perfiles en `WebPanelView.tsx:390-399` muestra solo un prefijo `~` sin etiqueta explícita `Medido`/`Estimado` y descarta `partial_cache` (`server.rs:1045-1089`). |
| **25** | **Pipeline de release** | **Cumple parcialmente / Con salvedades** | Acciones fijadas por SHA-1, `permissions: {}` mínimo, `persist-credentials: false`, sin `${{ ... }}` en `run:`, fallo atómico si falla un SO, licencias incluidas en artefactos y `.gitattributes` LF verificado. **Salvedades (`H6-01`, `H6-06`):** `release.yml` omite `cargo audit`/`cargo deny`/`npm audit`/`clippy`, usa cachés mutables, no detecta colisiones ni artefactos fuera de `SHA256SUMS.txt` en `publish-release`, carece de modo `dry-run`; los scripts replican el fallback inseguro de versión (`H2-09`), corrompen backticks en `README-PORTABLE.txt`, omiten `COPYFILE_DISABLE=1` en macOS y `tauri.conf.json` fija `"deb": { "depends": [] }`. El empaquetado nativo en Linux/macOS es **No determinable** estáticamente. |
| **26** | **Panel web y enlace de chat** | **Cumple parcialmente / Con salvedades** | **Enlace de chat (Cumple):** Tanto `SimpleModePanel.tsx:232, 1134-1144` como `WebPanelView.tsx:197, 437-447` muestran **Abrir interfaz de chat** únicamente cuando `currentStatus.state === "running"`, `runningEngineKind === "llama_cpp"` e `isSafeLoopbackEndpoint(endpoint)` es verdadero; con Ollama muestran **Copiar URL de API** y pista `ollama run <modelo>`. **Salvedades en Panel Web (`H6-03`):** Ventana TOCTOU en `handle_post_engine_start` (`server.rs:1203-1220`), `pick_ollama_binary` (`lib.rs:1572-1587`) no difunde `preferred_engine_kind` vía SSE, y `handle_post_engine_stop` (`server.rs:1244-1275`) detiene Ollama sin comprobar preferencia activa (divergencia entre D34 y el enunciado literal de la Invariante 26). |

---

## 4. Comportamientos del código no mencionados o en conflicto con `CONTEXTO_AUDITORIA_SpeedIA.md` y la documentación revisada

| Área | Afirmación en contexto / documentación | Comportamiento real verificado en `38eea16` |
| --- | --- | --- |
| **Conteo de comandos IPC** | `CONTEXTO_AUDITORIA_SpeedIA.md` §4 menciona *"~57 comandos"*. | `tauri::generate_handler!` (`src-tauri/src/lib.rs:3722-3781`) registra exactamente **58** comandos IPC, de los cuales 2 (`start_engine`, `run_startup_recovery`) no son invocados por `ui/src/api/tauriTransport.ts` (`H6-09`). |
| **Código de redirección al intercambiar token web** | `SECURITY.md:29` indica `303 See Other`. | `src-tauri/src/web_panel/server.rs:940` responde `StatusCode::FOUND` (**`302 Found`**) (`H6-05`). |
| **`Content-Type` en `POST` del Panel Web** | `SECURITY.md:34-40` indica que todo `POST` exige `Content-Type: application/json`. | `handle_post_engine_stop` (`server.rs:1244-1275`) no exige `Content-Type: application/json` (acepta cuerpo vacío o `{}`) (`H6-05`). |
| **Cabeceras de seguridad en `503`** | `SECURITY.md:42` indica que *toda* respuesta incluye `X-Content-Type-Options`, `X-Frame-Options`, `Referrer-Policy` y CSP. | La respuesta de saturación `503 Service Unavailable` (`server.rs:640-650`) envía solo `Cache-Control: no-store` (`H6-05`). |
| **Contenido de notas de release `v0.2.0`** | `README.md:83-94` incluye Linux, macOS y Ollama como características de `v0.2.0`. | `CHANGELOG.md:9-19` mantiene toda la Etapa 8 bajo `## [Unreleased]`, por lo que `release.yml:128` la omitiría de las notas de `v0.2.0` (`H6-05`). |
| **Arquitecturas publicadas y madurez Linux/macOS** | `README.md:30-45`, `README.es.md:30-45` y `GETTING_STARTED.md:10-14` listan `linux-arm64` y `macos-x64` sin aviso experimental. | `release.yml` solo compila `windows-x64`, `linux-x64` y `macos-arm64`; Linux y macOS no han sido probados en hardware real (`H6-05`). |
| **Manual testing CLI** | `docs/manual-testing.md:25` documenta `speedia-cli.exe engine download --backend vulkan --accept`. | El flag `--accept` fue eliminado en `H2-01` y el comando falla en tiempo de parseo (`H6-05`). |
| **Contención de procesos en macOS** | `README.md:92` resume la contención Unix sin aclarar la diferencia entre Linux y macOS. | En macOS no existe `PR_SET_PDEATHSIG` (`job_object.rs:101, 126-129`); `killpg` limpia procesos al cerrar normalmente, pero no ante `SIGKILL`/crash abrupto del proceso padre (Invariante 3). |
| **Mensajes dry-run en Linux/macOS** | `safety.rs` es el gestor multiplataforma de seguridad del sistema. | En modo `dry_run`, `safety.rs:577, 647, 932, 1149` registra literalmente `powercfg /setactive` y `"without modifying Windows"` también en Linux y macOS (`H6-08`). |
| **Bandeja / botón Reiniciar tras cambio de motor** | Se espera que el motor seleccionado (`active_engine_kind`) gobierne los lanzamientos. | `tray.rs:665` y `restart_engine` (`lib.rs:2080`) relanzan el último motor ejecutado en `ManagerState`, ignorando un cambio posterior de preferencia (`H6-03`). |
| **Parámetros Ollama sin rangos del catálogo** | `H-01` estableció validación de rangos del catálogo en todos los parámetros numéricos. | `build_ollama_env` (`ollama.rs:205-373`) omite `config.validate_parameters()` (`H6-02`). |

---

## 5. Aspectos no determinables estáticamente y plan de verificación

Dado que esta auditoría se ha ejecutado de forma estática sobre Windows (sin runners remotos ni máquinas Linux/macOS nativas), los siguientes aspectos **no son determinables estáticamente** y deben comprobarse antes de la publicación definitiva de `v0.2.0`:

1. **Empaquetado nativo Linux (`.AppImage`, `.deb`, `.tar.gz`) y metadatos de `.deb` (`H6-06`):**
   - *Cómo verificar:* Ejecutar el workflow `release.yml` en modo `dry-run` (tras implementar `H6-01`) o `bash ./scripts/package-linux.sh --version 0.2.0` en `ubuntu-latest` / una VM Ubuntu 22.04/24.04 limpia. Inspeccionar `dpkg-deb -I dist/release/SpeedIA-0.2.0-linux-x64.deb` para verificar el campo `Depends:` (comprobando si `"depends": []` en `tauri.conf.json:66` dejó el paquete sin `libwebkit2gtk-4.1-0` / `libayatana-appindicator3-1`), instalar en contenedor/VM limpia y lanzar tanto el `.deb` como el `.AppImage` y el `.tar.gz` portable (verificando `./data/` con `portable.flag`).
2. **Empaquetado nativo macOS (`.dmg`, `-app.tar.gz`) y comportamiento de Gatekeeper (`H6-06`):**
   - *Cómo verificar:* Ejecutar `bash ./scripts/package-macos.sh --version 0.2.0` en un Mac Apple Silicon (`macos-latest`). Verificar con `tar -tzf dist/release/SpeedIA-0.2.0-macos-arm64-app.tar.gz` la ausencia de archivos `._*`, comprobar `Info.plist` (`CFBundleShortVersionString == 0.2.0`), montar el `.dmg`, y confirmar el flujo de apertura sin notarización documentado en `README-MACOS.txt`.
3. **Ejecución real de `release.yml` de extremo a extremo (`H6-01`):**
   - *Cómo verificar:* Una vez añadido el input `dry_run: true`, lanzar `workflow_dispatch` sobre la rama candidata y verificar que los 3 jobs compilan, pasan `cargo audit`/`cargo deny`/`npm audit`/`clippy`, suben artefactos sin colisiones y superan `sha256sum -c SHA256SUMS.txt` con cobertura 1:1 antes de crear el tag `v0.2.0`.
4. **Apertura externa de `<a href="http://127.0.0.1:<port>" target="_blank" rel="noopener noreferrer">` dentro de WebView nativos (Windows WebView2, Linux WebKitGTK, macOS WKWebView):**
   - *Cómo verificar:* SpeedIA no incluye `tauri-plugin-opener` (`src-tauri/Cargo.toml` y `capabilities/default.json` tienen solo permisos de eventos). Comprobar manualmente en las tres plataformas que pulsar **Abrir interfaz de chat** en la ventana de escritorio Tauri abre el navegador predeterminado del sistema (o abre una nueva ventana funcional) y no queda bloqueado silenciosamente por WebKitGTK/WKWebView.
5. **Comportamiento en ejecución real de Linux y macOS (`Platform`, bandeja, diálogos nativos, contención de procesos):**
   - *Cómo verificar:* En una sesión gráfica Linux (X11 y Wayland) y en macOS: probar `powerprofilesctl` (y su ausencia), `setpriority`/`nice` sin privilegios, `PR_SET_PDEATHSIG` tras `kill -9 <pid-speedia>` en Linux (confirmando que `llama-server` y `ollama serve` mueren), documentación del límite conocido en macOS ante `SIGKILL`, icono/menú de bandeja (`libayatana-appindicator3` / NSStatusItem) y diálogos de selección de archivo/carpeta.
6. **Pruebas de accesibilidad con lectores de pantalla y teclado reales (`H6-04`):**
   - *Cómo verificar:* Tras corregir `H6-04`, validar manualmente con teclado completo y lector de pantalla (NVDA en Windows, Orca en Linux, VoiceOver en macOS) el flujo de 3 pasos de `FirstRunWizard`, los tooltips de `AdvancedParamsPanel` (`Escape` y zoom al 200%) y las confirmaciones `aria-live` del Panel Web y Modo Simple.
