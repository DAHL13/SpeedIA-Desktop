# SpeedIA — Estado de las correcciones de auditoría

El agente actualiza esta tabla después de cada hallazgo. **Estado:** Pendiente · En curso · Corregido · No reproducible · Parcial · Sin acción.

| ID | Severidad | Fase | Estado | Commit | Nota |
| --- | --- | :---: | --- | --- | --- |
| `H-01` | Crítica | 1 | Corregido | `3b5f1b0` | Eliminado `extra_args` (`deny_unknown_fields`), host solo `127.0.0.1` (D3), rangos del catálogo y `override_tensors` validados; tests con env vars `SPEEDIA_FAKE_SRV_*` (D8). |
| `H2-01` | Crítica | 1 | Corregido | `d824ba4` | IPC `download_llama_release(tag, asset_name)` resuelta en backend (D4); validación estricta de `asset_name`, `size_bytes > 0`, SHA-256 obligatorio, lista blanca de hosts GitHub + redirecciones, guardas RAII, y `accepted_by_user: false` siempre con paso separado mostrando tag/asset/SHA-256 (D5). |
| `H2-02` | Alta | 1 | Corregido | `4a73417` | Eliminado `binary_path` de todos los comandos IPC; diálogos nativos movidos a Rust (`pick_custom_engine_binary`, `pick_model_file`, `export_profile_json`, `import_profile_json`), restricción estricta a `llama-server(.exe)`, bloqueo de rutas UNC/dispositivos y de exportación hacia `SpeediaPaths`, y validación de `config` antes de escribir `engine.json`. |
| `H-02` | Alta | 1 | Corregido | `a6a4630` | Verificación fail-closed bajo `engines_dir`, tipo `ApprovedEngineBinary` en todos los puntos de ejecución (`probe_*`, `LlamaBenchDriver`, `spawn_server_process`, CLI y Tauri), `installed_engines.json` atómico y `discover_engines` sin bypass de `custom_binary_path`. |
| `H2-04` | Alta | 1 | Corregido | `c3b8597` | Límites en respuesta JSON de releases (4 MiB), descarga (2 GiB) y extracción (`ExtractLimits`: entradas, tamaño por archivo y total), máscara Unix `0o700`/`0o600`, manejo explícito de symlinks/hard links en `.tar.gz`/`.zip`, y promoción con backup-swap verificando `llama-server` antes de tocar `install_dir`. |
| `H2-06` | Media | 1 | Corregido | `c406894` | Lista blanca de redirecciones GitHub, rechazo de `digest` malformado sin degradación silenciosa, registro de `sha256_verified` y `cudart` compañero en manifiesto/UI/CLI, aviso cuando falta SHA-256, clasificación robusta (`llama-`/`cudart-` + `bin`, `hip`->ROCm, prioridad `cpu` sobre `avx512`) y selección de release por `published_at`. |
| `H2-05` | Alta | 1 | Corregido | `64e0088` | Eliminado el fallback a `%TEMP%\speedia` (`SpeediaPaths::resolve() -> Result`, D6), rechazo de directorios symlink en `ensure_dirs()` y aplicación de permisos restrictivos (`0o700` en Unix y DACL protegida solo-usuario/SYSTEM/Administradores en Windows NTFS). |
| `H3-08` | Alta | 1 | Corregido | `60e1818` | Lectura acotada (`read_bounded_utf8_file`) en `engine.json` (256 KiB), `profiles.json` (2 MiB), importación de perfiles (256 KiB), `installed_engines.json` (1 MiB), `bench_cache.json` (8 MiB, LRU 100 entradas) y `tuner_checkpoint.json` (2 MiB); validación semántica completa en todos los almacenes (host `127.0.0.1`, `port > 0`, esquema exacto `ENGINE_SETTINGS_SCHEMA_V1`, IDs únicos, velocidades finitas > 0) y cuarentena automática `.corrupt.*.bak` con aviso sin bloquear perfiles integrados. |
| `H2-08` | Media | 1 | Corregido | `83ca5c5` | Validación estricta de `Profile.id` (`[A-Za-z0-9:_-]+`, `<= 80`), `name` (`<= 100`, sin control), `description` (`<= 500`, sin control), tope de 200 perfiles personalizados, normalización segura de IDs al importar/guardar, validación de `LifecycleOptions` (`max_attempts <= 20`, `backoff_ms: 50..=60000`, `startup_timeout_secs: 5..=600`, `idle_timeout_secs: 1..=86400`), `time_budget_secs` en `5..=3600` y `get_engine_logs` acotado a `1..=2000`. |
| `H3-09` | Media | 1 | Corregido | `96ad60f` | Centralizado `speedia_core::write_atomic_unique` (temporal único `<nombre>.<pid>.<nonce>.tmp`, `0o600` en Unix, `sync_all`, guarda RAII y reintentos ante contención transitoria en Windows) en `engine.json`, `profiles.json`, `bench_cache.json`, `tuner_checkpoint.json` e `installed_engines.json`; serializados los ciclos leer-modificar-escribir en `AppEngineState` (`settings_io_lock`, `profiles_io_lock`, `bench_io_lock`) y registrados/propagados los errores de guardado sin descartarlos silenciosamente. |
| `H2-07` | Media | 1 | Corregido | `03160e3` | Reducidos los permisos en `src-tauri/capabilities/default.json` a `["core:event:allow-listen", "core:event:allow-unlisten"]` (eliminados `core:default` y `dialog:default` al ejecutarse los diálogos en Rust); sustituido `style={{ width }}` en `TunerPanel.tsx` por `<progress>` nativo y endurecida la CSP en `tauri.conf.json` sin `'unsafe-inline'` y con `default-src 'none'`, `object-src 'none'`, `base-uri 'none'`, `form-action 'none'` y `frame-ancestors 'none'`. |
| `H2-10` | Baja | 1 | Corregido | `a725c37` | Endurecido `format_command_line` con eliminación de secuencias ANSI, caracteres de control y BiDi y entrecomillado literal con comillas simples (`''` en Windows, `'\''` en POSIX) para todo argumento fuera de `[A-Za-z0-9._:/\\=-]`; añadido rechazo de control/BiDi en `EngineConfig::validate()` y `sanitizeDisplayText` en UI para comandos, logs, perfiles, modelos y etiquetas. |
| `H2-12` | Informativa | 1 | Sin acción | — | Re-verificado `ui/src/` con 0 sumideros XSS (`dangerouslySetInnerHTML`, `innerHTML`, `<Trans>`, `eval`, `href` dinámicos, `fetch`/`localStorage`) tras los cambios de la Fase 1; observaciones menores de atomicidad cubiertas por `H2-01` (`download_lock`, `staging_dir` y `.part` únicos) y `H3-09` (`write_atomic_unique` en los 5 archivos de estado; `restore.json` queda para Fase 2 `H-03`). |
| `H-06` | Alta | 2 | Corregido | `e7b421f` | Resuelto `powercfg.exe` con ruta absoluta vía `GetSystemDirectoryW` (`System32`), timeout de 10 s con lectura acotada y decodificación OEM (`GetOEMCP` + `MultiByteToWideChar`) (D7); desactivado el cambio automático de plan en batería por defecto con opción explícita `switch_power_plan_on_battery` en ajustes/UI/CLI y aviso `power_plan_skipped_on_battery` (D2). |
| `H-05` | Alta | 2 | Corregido | `9f979e7` | Sustituido `BufRead::read_line(&mut String)` por lectura en bytes acotada (`fill_buf` + `from_utf8_lossy`) en `logs.rs` (tope 64 KiB por línea) y `bench.rs` (tope 64 KiB por línea y 8 MiB total), drenando siempre hasta EOF sin romper el pipe ante bytes no UTF-8. |
| `H-07` | Media | 2 | Corregido | `5aed143` | Persistida identidad de proceso (`engine_process_created_at_100ns` vía `GetProcessTimes` y `engine_image_name` vía `QueryFullProcessImageNameW`); sustituido `GetExitCodeProcess == STILL_ACTIVE` por `WaitForSingleObject(handle, 0)` tratando `ERROR_ACCESS_DENIED` como no-propio; validación estricta de GUID, `pid > 0` y tope de 64 KiB/64 entradas en `RestoreJournal`; verificación de `action.pid` y prohibición de elevar prioridad en `restore_all()`. |
| `H-03` | Alta | 2 | Corregido | `9a54eed` | Añadida exclusión de instancia única (`tauri-plugin-single-instance` en app Tauri + `InstanceLock` con Mutex nombrado Win32/flock Unix en CLI `run`/`bench` y `EngineManager`) y `JournalFileLock` (`restore.json.lock`); asociadas entradas a `(owner_pid, session_id)` para que `restore_all()` y `update_engine_process()` no toquen entradas ajenas; cuarentena sin sobrescritura ante `restore.json` corrupto en `apply_for_engine()` abortando mutaciones al SO; escritura atómica con temporales únicos (`write_atomic_unique`). |
| `H-04` | Alta | 2 | Corregido | `66d58f8` | Serializados `start()`/`stop()`/`restart()` en `EngineManager` con `lifecycle_lock` y `join()` defensivo en `spawn_supervisor()`; comprobación de `stop_requested` antes/después de spawnear con `kill()` + `wait()` en `supervisor_loop`; bloqueado el lanzamiento/reinicio de `llama-server` mientras `TunerController` está `Running` (IPC y bandeja) y abortado `start_autotune` si falla `manager.stop()`. |
| `H-08` | Media | 2 | Corregido | `aba5375` | Implementado `ProcessJobGuard::spawn_attached` (`CREATE_SUSPENDED` + `AssignProcessToJobObject` + `ResumeThread` en Windows) para `llama-server`, `llama-bench` (sin `.ok()` silencioso) y todos los sondeos (`--version`, `--help`, `--list-devices`) con `run_probe_command` (timeout 15 s, lectura acotada, `current_dir` y soporte de `cancel_flag`), y completado `wait()` + `join()` ante error de `try_wait()` en `bench.rs`. |
| `H-12` | Media | 2 | Corregido | `64432c5` | Comprobado `is_oom_output` solo con salida no-cero o fallo de parseo JSON y ajustado patrón a `"memory allocation failed"`; añadido tope por trial individual (`DEFAULT_TRIAL_TIMEOUT_SECS = 120 s`) sin abortar la sesión completa si queda presupuesto; ocultado a bandeja en `CloseRequested` mientras corre el tuner, guarda RAII `TunerRunGuard` ante pánicos en `start_autotune` y espera acotada (`join_with_timeout(3 s)`) en `RunEvent::Exit`/`TRAY_ID_QUIT`. |
| `H-11` | Media | 2 | Corregido |  | Verificada disponibilidad del puerto TCP `127.0.0.1:<port>` antes de lanzar `llama-server`; añadido `--slots` automáticamente cuando `idle_timeout_secs` está activo y el binario lo soporta; distinguido `401`/`404`/`501` en `poll_llama_slots` para suspender la descarga por inactividad con aviso visible (`last_note`) en lugar de matar inferencia activa. |
| `H-09` | Media | 2 | Pendiente |  |  |
| `H-10` | Media | 2 | Pendiente |  |  |
| `H-13` | Baja | 2 | Pendiente |  |  |
| `H-14` | Baja | 2 | Pendiente |  |  |
| `H-15` | Baja | 2 | Pendiente |  |  |
| `H-16` | Informativa | 2 | Pendiente |  |  |
| `H3-01` | Alta | 3 | Pendiente |  |  |
| `H3-02` | Alta | 3 | Pendiente |  |  |
| `H3-03` | Alta | 3 | Pendiente |  |  |
| `H3-04` | Media | 3 | Pendiente |  |  |
| `H3-12` | Media | 3 | Pendiente |  |  |
| `H3-05` | Alta | 3 | Pendiente |  |  |
| `H3-06` | Media | 3 | Pendiente |  |  |
| `H3-07` | Media | 3 | Pendiente |  |  |
| `H3-10` | Media | 3 | Pendiente |  |  |
| `H2-03` | Alta | 3 | Pendiente |  |  |
| `H2-09` | Media | 3 | Pendiente |  |  |
| `H2-11` | Baja | 3 | Pendiente |  |  |
| `H3-14` | Media | 3 | Pendiente |  |  |
| `H3-15` | Baja | 3 | Pendiente |  |  |
| `H3-13` | Media | 3 | Pendiente |  |  |
| `H3-11` | Informativa | 3 | Pendiente |  |  |

## Hallazgos de otras fases anotados durante el trabajo

- `H-03` / `H-07` (Fase 2): `crates/speedia-core/src/restore.rs` sigue usando el sufijo `.tmp` fijo y lectura sin cota; al abordar la Fase 2 podrá reutilizar directamente `speedia_core::write_atomic_unique` y `speedia_core::read_bounded_utf8_file`.
- `H2-11` (Fase 3): tras mover los diálogos al lado Rust en `H2-02`, `ui/src/` ya no importa `@tauri-apps/plugin-dialog`, pero el paquete sigue listado en `ui/package.json` y puede limpiarse al revisar dependencias en la Fase 3.
- `H3-12` (Fase 3): aunque `H2-08` acotó `time_budget_secs` en IPC/CLI (`5..=3600`), `crates/speedia-engine/src/bench.rs` sigue calculando `Instant::now() + remaining_budget` sin `checked_add`, pendiente de su corrección en la Fase 3.
