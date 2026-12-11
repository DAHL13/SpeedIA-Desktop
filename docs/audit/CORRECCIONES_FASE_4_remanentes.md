# SpeedIA — Correcciones de auditoría · Fase 4: remanentes de la verificación

> **Antes de empezar:** lee `docs/audit/CORRECCIONES_00_REGLAS.md` (reglas y decisiones), `docs/audit/AUDITORIA_verificacion.md` (informe de verificación sobre el commit `2b05fde`), `docs/audit/CORRECCIONES_ESTADO.md`, `docs/plan/00_CONTEXTO.md` y `docs/plan/PROGRESO.md`. Ejecuta únicamente esta fase.

La verificación final confirmó 30 hallazgos como **Cerrados** y 13 como **Parcialmente cerrados**, con 0 abiertos. Esta fase corrige **solo** lo que la verificación dejó pendiente y que merece arreglarse ahora: 1 regresión de severidad alta, 7 de severidad media y 7 bajas seleccionadas. El resto de lo bajo e informativo va al backlog (`docs/audit/BACKLOG_AUDITORIA.md`) y **no se toca en esta fase**.

Se aplican las mismas reglas generales: verificar que el problema sea real, cambio mínimo, prueba que falle antes y pase después, un commit por ítem con su ID (`fix(audit): V-03 ...`) y actualizar el estado después de cada uno. Los IDs `V-xx` son nuevos y apuntan a la sección 3 del informe de verificación (`AUDITORIA_verificacion.md`), donde están las ubicaciones exactas, la condición de fallo y la recomendación.

| Orden | ID | Severidad | Origen | Problema |
| :---: | --- | --- | --- | --- |
| 1 | `V-01` | Alta | `H3-06` / `H3-07` | El checkpoint del autoajuste pierde el ganador de un paso al agotarse el presupuesto |
| 2 | `V-02` | Media | `H-03` | `InstanceLock` en Windows se puede esquivar en un primer arranque limpio |
| 3 | `V-03` | Media | `H3-09` | Carrera (*lost update*) en `bench_cache.json` y `tuner_checkpoint.json` dentro de Tauri |
| 4 | `V-04` | Media | `H3-07` | Divergencia entre el sondeo de `llama-bench` y el de `llama-server` en caché y checkpoints |
| 5 | `V-05` | Media | `H3-06` | Inflado de `peak_tg`/`peak_pp` al reanudar con ensayos rechazados |
| 6 | `V-06` | Media | `H-01` | Las heurísticas pueden emitir `ctx_size < 128`, que ahora se rechaza al validar |
| 7 | `V-07` | Media | `H3-14` | Salto de encabezados `h2 → h4` en `TunerPanel` y regiones sin etiqueta |
| 8 | `V-08` | Media | `H2-09` / `H2-11` | Riesgo de fallo del job `security-audit` por `tar 0.4.46` |
| 9 | `V-09` | Baja | `H-11` / `H3-15` | El aviso de descarga por inactividad se oculta mientras el motor corre y está solo en inglés |
| 10 | `V-10` | Baja | `H3-08` | La cuarentena de archivos corruptos no se avisa en la interfaz de Tauri |
| 11 | `V-11` | Baja | `H2-05` | Directorios y permisos: `ensure_dirs()` no se llama al arrancar y los fallos de DACL se silencian |
| 12 | `V-12` | Baja | `H2-01` | `accept_managed_engine` escribe `installed_engines.json` sin `download_lock` |
| 13 | `V-13` | Baja | `H2-04` | El rollback de `promote_staged_install` deja un `install_dir` parcial |
| 14 | `V-14` | Baja | `H3-04` | `suggested_cpu_moe` no comprueba que el reparto quepa antes de activarse |
| 15 | `V-15` | Baja | `H3-10` | El caché de detalles de RAM memoriza errores o timeouts de WMI durante toda la sesión |

## Instrucciones por ítem

### `V-01` — Alta

**Ubicación:** `crates/speedia-core/src/tuner.rs` líneas 2151-2162, 2309-2320, 2377-2384, 2436-2449, 2487-2501, 2547-2561 y 2675-2688; se lee en `src-tauri/src/lib.rs` 2153-2167.

**Problema:** tras `commit_step_best`, `save_cp(&mut cp)` solo se llama si `!budget_exhausted`. Si un candidato ganador queda en `tested_signatures` y el presupuesto se agota antes de guardar, al reanudar ese candidato se salta y su mejora se pierde.

**Arreglo:** llama a `save_cp` tras `commit_step_best` también cuando `budget_exhausted` es `true` (y en la rama final de la línea ~2675). **Prueba:** simula el agotamiento del presupuesto justo después de un ganador de paso, reanuda y comprueba que `current_best_config` conserva el ganador y que no se vuelve a ensayar.

### `V-02` — Media

**Ubicación:** `crates/speedia-platform/src/instance_lock.rs` 78-84 y 121-135; `crates/speedia-cli/src/main.rs:1302`.

**Problema:** en Windows, `try_acquire` no crea `scope_dir` antes de `windows_mutex_name`, que usa `fs::canonicalize(...).unwrap_or_else(...)`. En un primer arranque sin la carpeta, dos instancias derivan nombres de mutex distintos.

**Arreglo:** en la rama Windows, `fs::create_dir_all(scope_dir)` antes de calcular el nombre. **Prueba:** con un directorio inexistente, una segunda adquisición debe fallar. Corrige también el test `instance_lock_prevents_concurrent_acquisition_and_releases_on_drop`, que crea el directorio antes y oculta el fallo.

### `V-03` — Media

**Ubicación:** `src-tauri/src/lib.rs` 64, 2021-2222, 2244 y 2263; `crates/speedia-core/src/tuner.rs` 1461, 1558, 1635 y 2677-2686.

**Arreglo:** el hilo trabajador de `start_autotune` debe tomar `state.bench_io_lock` alrededor de **cada lectura o escritura** de `bench_cache.json` y `tuner_checkpoint.json`, **sin retener el lock durante la ejecución de `llama-bench`**. **Prueba:** un test que ejecute `clear_bench_cache` entre una carga y un guardado del trabajador y verifique que no se reintroducen entradas borradas.

### `V-04` — Media

**Ubicación:** `crates/speedia-engine/src/bench.rs` 506-515 frente a `src-tauri/src/lib.rs` 668-696, 760-772, 1806-1820 y 1889-1914.

**Problema:** el autoajuste guarda la clave de caché con la versión y los backends sondeados en `llama-bench`, pero los cuatro consumidores de Tauri consultan con el sondeo de `llama-server`. Si difieren, la interfaz nunca obtiene *cache hit*.

**Arreglo:** sondea y cachea también los metadatos de `llama-bench` en `AppEngineState` y úsalos en las búsquedas de caché y checkpoint. Corrige de paso que `build_tuner_status_snapshot` construya `compatible_key` con `allow_kv_quality_loss: false` cuando el checkpoint se creó con `true` (`tuner.rs:964-972`, `lib.rs:1909-1910, 1931-1934`). **Prueba:** simula `llama-bench` y `llama-server` con versiones o backends distintos y comprueba el *hit* correcto.

### `V-05` — Media

**Ubicación:** `crates/speedia-core/src/tuner.rs` 1842-1853.

**Arreglo:** el `fold` que reconstruye `peak_tg` y `peak_pp` al reanudar debe filtrar por `matches!(t.outcome, TrialOutcome::Baseline | TrialOutcome::Accepted)`. **Prueba:** un checkpoint con un ensayo `RejectedSlower` de pico extremo no debe elevar `peak_pp` tras reanudar.

### `V-06` — Media

**Ubicación:** `crates/speedia-core/src/heuristics.rs` 198 y 221; `planner.rs:704`; `engine_config.rs` 148-150; mínimo `128` en `param_catalog.json:98`.

**Arreglo:** define un piso de `128` en `heuristics.rs` cuando `model_max_ctx >= 128`; para modelos diminutos con `context_length < 128`, decide el comportamiento más simple y coherente con la validación (por ejemplo, usar el máximo del modelo y permitirlo explícitamente en la validación) y documéntalo. **Prueba:** un perfil integrado para un GGUF con `context_length` pequeño y para memoria mínima debe pasar `validate()` y `preview_engine_command`.

### `V-07` — Media (con un ítem bajo agregado)

**Ubicación:** `ui/src/components/TunerPanel.tsx` 87, 330 y 364; `AdvancedParamsPanel.tsx:365`.

**Arreglo:** `<h3>` en lugar de `<h4>` para los subtítulos cuando `!compact`. Añade `tabIndex={0}`, `role="region"` y `aria-label` a `.diff-table-wrap` del modo Avanzado y `role="region"` a `<pre className="command-box">`. **Prueba:** test de componente que verifique la jerarquía de encabezados y los atributos.

### `V-08` — Media

**Ubicación:** `.github/workflows/ci.yml` 76-78, `deny.toml:19`, `Cargo.lock` 3911-3914.

**Qué hacer:** instala `cargo-audit` y `cargo-deny` localmente (la verificación no pudo ejecutarlos) y corre `cargo audit` y `cargo deny check`. Si fallan por el advisory de `tar 0.4.46` (no alcanzable desde SpeedIA, no existe aún `0.4.47`), añade una excepción **explícita y documentada** con motivo y fecha de revisión; si pasan, anota el resultado y no cambies nada. Verifica además cuál es la versión más reciente de `tar` en crates.io antes de decidir.

### `V-09` — Baja

**Ubicación:** `ui/src/components/EnginePanel.tsx` 437-441; `crates/speedia-engine/src/manager.rs` 846, 875, 1093 y 1145.

**Arreglo:** muestra `last_note` también cuando el estado es `running` y devuélvelo como código estructurado para localizarlo (es/en), en lugar de cadena en inglés. **Prueba:** test DOM que verifique la visibilidad en estado `running`.

### `V-10` — Baja

**Ubicación:** `src-tauri/src/lib.rs` 73-99; `crates/speedia-core/src/lib.rs` 180-191.

**Arreglo:** cuando un archivo de estado se pone en cuarentena, notifica a la interfaz (no solo `tracing::warn!`) y haz que `quarantine_corrupt_file` reintente ante errores de Windows `5` y `32`.

### `V-11` — Baja

**Ubicación:** `crates/speedia-engine/src/paths.rs` 95-137, 203-213 y 302-366; `logs.rs` 378-388.

**Arreglo:** llama a `ensure_dirs()` al arrancar y en `ProfileStore`, `SystemGuard` y `open_log_writer`; usa `restrict_file_permissions` para los logs (`0o600` en Unix); no silencies los fallos de `apply_windows_owner_only_dacl` (registra y avisa) y verifica el propietario previo.

### `V-12` — Baja

**Ubicación:** `src-tauri/src/lib.rs` 1171-1181. **Arreglo:** toma `download_lock` en `accept_managed_engine` al actualizar `installed_engines.json`.

### `V-13` — Baja

**Ubicación:** `crates/speedia-engine/src/download.rs` 1634-1639. **Arreglo:** en el rollback de `promote_staged_install` tras un fallo de copia entre dispositivos, borra el `install_dir` parcial antes de restaurar `bak`. **Prueba:** simula el fallo y comprueba que no queda una instalación a medias.

### `V-14` — Baja

**Ubicación:** `crates/speedia-core/src/planner.rs` 296-342. **Arreglo:** valida que `moe_eval.ram.fits` sea verdadero antes de activar `suggested_cpu_moe` y sobrescribir `suggested_gpu_layers`.

### `V-15` — Baja

**Ubicación:** `crates/speedia-core/src/hardware.rs` 391-435 y 608-616. **Arreglo:** `RAM_DETAILS_CACHE` solo debe memorizar resultados correctos; un error o timeout de WMI no se cachea durante toda la sesión.

## Criterios de aceptación de la fase

- Un checkpoint reanudado tras agotar el presupuesto conserva el ganador del último paso y no lo vuelve a ensayar.
- Con carpeta de datos inexistente, no se pueden abrir dos instancias de `run`/`bench` en paralelo en Windows.
- Los perfiles integrados generados para modelos pequeños o memoria mínima superan la validación.
- La interfaz obtiene *cache hit* aunque `llama-bench` y `llama-server` difieran.
- `cargo audit` y `cargo deny check` se ejecutaron y su resultado está documentado.
- La batería completa pasa (`cargo fmt`, `clippy -D warnings`, `cargo test --workspace`, y en `ui/`: `typecheck`, `test`, `build`).

## Al terminar

1. Añade una sección **"Fase 4 (verificación)"** a `docs/audit/CORRECCIONES_ESTADO.md` con una fila por `V-xx`: estado, commit y nota.
2. Actualiza la sección "Correcciones de auditoría" de `docs/plan/PROGRESO.md`.
3. Haz commit, entrega el reporte (formato de `CORRECCIONES_00_REGLAS.md`, sección 4) y **detente**.
4. **No toques nada del backlog** (`BACKLOG_AUDITORIA.md`) en esta fase.

## Prompt de arranque

```
Lee docs/audit/CORRECCIONES_00_REGLAS.md, docs/audit/AUDITORIA_verificacion.md,
docs/audit/CORRECCIONES_ESTADO.md, docs/plan/00_CONTEXTO.md, docs/plan/PROGRESO.md
y docs/audit/CORRECCIONES_FASE_4_remanentes.md.
Ejecuta únicamente la Fase 4 siguiendo las reglas generales. No toques el backlog.
Al terminar: actualiza CORRECCIONES_ESTADO.md y PROGRESO.md, haz commit,
entrégame el reporte y detente.
```
