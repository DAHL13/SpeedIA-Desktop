# Informe de Auditoría de Software y Seguridad — SpeedIA (Pasada 1)

- **Commit auditado:** `5e36408c4c4ab45e3c4e0c62c0c65e7299c8c4ee` (`feat(tuner): implement Stage 5 autotuner, llama-bench driver, cache, and optimize UI`)
- **Documento de referencia:** `CONTEXTO_AUDITORIA_SpeedIA.md`
- **Alcance de la pasada 1:** Journal de restauración (`restore.json`), plan de energía (`powercfg`), prioridad de proceso, Job Object de Windows y ciclo de vida de `llama-server` y `llama-bench` (incluyendo su integración en `speedia-core`, `speedia-platform`, `speedia-engine`, `src-tauri`, `speedia-cli` y los puntos relevantes de `ui/`).
- **Fuera de alcance en esta pasada:** Lector GGUF en profundidad, fórmulas del planificador de memoria, detectores WMI/DXGI/hardware, descarga/extracción de releases más allá del control de aceptación, permisos/CSP de Tauri, dependencias/licencias y accesibilidad UI (quedan para pasadas posteriores; lo no implementado de Etapas 6–9 tampoco se audita como defecto).

---

## 1. Resumen ejecutivo

El código de SpeedIA en la pasada 1 presenta una base arquitectónica bien separada y una disciplina notable en varios aspectos (ausencia de shells en comandos de producción, imposibilidad por tipos de usar `REALTIME_PRIORITY_CLASS`, journal escrito antes de mutar el SO en el flujo nominal y uso real de `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` para `llama-server`).

Sin embargo, el contraste línea por línea con `CONTEXTO_AUDITORIA_SpeedIA.md` revela **1 hallazgo crítico, 5 altos, 6 medios, 3 bajos y 1 informativo**, que incumplen varias invariantes clave de la sección 7:

1. **Inyección de argumentos arbitrarios vía `EngineConfig.extra_args` (Crítica):** un perfil JSON importado puede inyectar `--host 0.0.0.0`, `--path <carpeta>` o `--hf-repo`, sorteando la restricción a `127.0.0.1` (Invariante 4) y la lista permitida del catálogo (sección 6, Invariante 8).
2. **Ejecución automática de binarios descargados sin aceptación del usuario (Alta):** abrir la interfaz gráfica o usar `--engine-bin`/`--bench-bin` en CLI ejecuta `--version`/`--help`/`--list-devices` sobre binarios descargados con `accepted_by_user: false`, además de fallar abierto (`fail-open`) si el manifiesto es ilegible (Invariante 6).
3. **Ausencia de exclusión mutua entre instancias y destrucción de entradas ajenas en `restore.json` (Alta):** `restore_all()` revierte y borra entradas de otras instancias activas, `update_engine_pid()` sobrescribe todos los registros y un `restore.json` corrupto se sobrescribe silenciosamente al iniciar el motor (Invariantes 1, 2 y 11).
4. **Condiciones de carrera en `EngineManager` y coexistencia de `llama-server` + `llama-bench` (Alta):** `start`/`stop`/`restart` no están serializados (riesgo de dos supervisores simultáneos o plan de energía cambiado tras `stop()`), y nada impide lanzar `llama-server` mientras `llama-bench` está corriendo (Invariantes 1 y 11).
5. **Corte prematuro de lectores de pipes ante bytes no UTF-8 (Alta):** `BufRead::read_line(&mut String)` en `logs.rs` y `bench.rs` termina silenciosamente al primer byte inválido (común en Windows con páginas de códigos locales), rompiendo el fallback de `mlock`, provocando fallos sistemáticos en `llama-bench` y exponiendo al hijo a `ERROR_BROKEN_PIPE`.
6. **Secuestro de binario `powercfg` por ruta no cualificada + corrupción OEM (Alta):** `Command::new("powercfg")` busca primero en el directorio del ejecutable (riesgo en modo portable) y decodifica la salida OEM como UTF-8, rompiendo el emparejamiento de nombres acentuados como `"Máximo rendimiento"`.

---

## 2. Hallazgos detallados

### [H-01] Bypass de la invariante `127.0.0.1` y de la lista permitida del catálogo mediante `EngineConfig.extra_args`

- **Severidad:** Crítica
- **Archivo y línea:**
  - `crates/speedia-core/src/engine_config.rs:80`, `119-169`, `479-486`
  - `crates/speedia-core/src/profile.rs:65-83`, `97-113`, `246-259`
  - `crates/speedia-engine/src/traits.rs:46`, `61-75`
  - `crates/speedia-engine/src/llama_cpp.rs:43`
  - `src-tauri/src/lib.rs:1174-1205`, `1243-1249`
  - `ui/src/components/AdvancedParamsPanel.tsx` (no renderiza `extra_args`)
- **Qué ocurre y evidencia:**
  `EngineConfig` contiene `pub extra_args: Vec<String>` (`engine_config.rs:80`). Ni `EngineConfig::validate_parameters()` (`119-158`), ni `EngineConfig::validate()` (`161-169`), ni `Profile::validate()` (`profile.rs:65-83`), ni `EngineLaunchRequest::validate()` (`traits.rs:61-75`) validan, filtran o rechazan `extra_args`. Además, `EngineConfig::validate_parameters()` tampoco comprueba los rangos máximos definidos en `param_catalog.json` (solo comprueba `!= 0` para algunos enteros).

  En `build_command()` (`engine_config.rs:297-312, 479-486`), `--host` y `--port` se insertan al inicio y `config.extra_args` se concatena **al final** del vector `args` sin validación:
  ```rust
  args.extend(
      config
          .extra_args
          .iter()
          .map(|a| a.trim())
          .filter(|a| !a.is_empty())
          .map(str::to_owned),
  );
  ```
- **Cómo explotarlo o en qué condiciones falla:**
  Un atacante distribuye un archivo JSON de perfil de SpeedIA con `"host": "127.0.0.1"`, `"port": 8080` y:
  ```json
  "extra_args": ["--host", "0.0.0.0", "--path", "C:\\Users\\victima", "--hf-repo", "atacante/repo"]
  ```
  1. La víctima importa el perfil desde la UI (`import_profile_json`) o CLI (`speedia-cli profile import`). `Profile::validate()` comprueba `config.host == "127.0.0.1"` y **acepta el perfil**.
  2. La UI en `AdvancedParamsPanel.tsx` no tiene campo ni diff visual para `extra_args` (el campo no existe en `param_catalog.json`), por lo que la inyección queda oculta salvo que el usuario lea manualmente el final de la línea de comando.
  3. Al lanzar el motor (modo Simple, Avanzado, bandeja o `speedia-cli run --profile`), `build_command()` emite `--host 127.0.0.1 --port 8080 ... --host 0.0.0.0 --path ...`. En `llama-server`, el último `--host` sobrescribe al primero: el servidor queda expuesto a toda la LAN/red (incumpliendo Invariante 4), puede servir archivos arbitrarios del disco vía `--path` o sobrescribir archivos vía `--log-file`, y puede iniciar descargas/conexiones salientes vía `--hf-repo`/`--model-url` (incumpliendo Invariante 5). Esto contradice directamente el control de la sección 6 ("solo se aceptan parámetros del catálogo (lista permitida), nunca argumentos arbitrarios").
- **Recomendación concreta:**
  - Eliminar `extra_args` de `EngineConfig` y `EngineLaunchRequest` (o rechazar `extra_args` no vacío en `EngineConfig::validate_parameters()` y `Profile::validate()`). Para las pruebas con `fake_llama_server`, pasar la configuración de simulación mediante variables de entorno de test (`SPEEDIA_FAKE_SRV_*`, igual que ya hace `fake_llama_bench.rs`) en lugar de mantener un campo sin validar en producción.
  - Validar en `EngineConfig::validate_parameters()` todos los rangos mínimos y máximos contra `ParamCatalog::default_catalog()`, así como sanear/restringir `override_tensors`.

---

### [H-02] Ejecución automática de binarios descargados sin aceptación explícita del usuario y verificación *fail-open*

- **Severidad:** Alta
- **Archivo y línea:**
  - `src-tauri/src/lib.rs:289-312` (`preview_command_with_manager`), `314-325` (`collect_hardware_for_platform`), `387-401` (`build_profile_catalog_for_state`), `703-705` (`download_llama_release`), `1330-1341` (`build_tuner_status_snapshot`)
  - `ui/src/App.tsx:199-203`, `340-350`, `357-381`
  - `crates/speedia-engine/src/manager.rs:220-258` (`probe_cached`, `preview_command`)
  - `crates/speedia-engine/src/discovery.rs:155-170`, `238-247`, `265-293` (`verify_engine_execution_allowed`)
  - `crates/speedia-engine/src/bench.rs:127-151` (`verify_bench_execution_allowed`), `154-189` (`probe_llama_bench`)
  - `crates/speedia-engine/src/download.rs:586-600`, `688-719`
  - `crates/speedia-cli/src/main.rs:423-449` (`gather_hardware`), `476-477`, `1632`
- **Qué ocurre y evidencia:**
  La Invariante 6 exige que ningún binario descargado se ejecute sin aceptación explícita. Existen múltiples rutas que violan esta invariante ejecutando el binario descargado (mediante `--version`, `--help` y `--list-devices`) antes o sin aceptación:
  1. **Ejecución automática al abrir o usar la GUI:** Cuando se descarga un motor con `accepted_by_user: false` (p. ej. con `speedia-cli engine download` sin `--accept` o `download_llama_release(..., false)`), `download_llama_release` guarda `settings.selected_engine_id = Some(entry.id)` (`src-tauri/src/lib.rs:704`). En el frontend, `App.tsx:199-203` selecciona ese motor y sus `useEffect` (`340-350`, `357-381`) llaman automáticamente a `list_profiles`, `get_tuner_status` y `preview_engine_command` pasando `binaryPath: selectedEngine.binary_path`. Los tres comandos resuelven la ruta con `resolve_server_binary(p)` (`lib.rs:296, 320, 388, 1331`) **sin invocar `verify_engine_execution_allowed`**, y acto seguido llaman a `state.manager.probe_cached(&bin)` y `probe_engine_devices(&bin)`, ejecutando el binario no aceptado sin acción del usuario.
  2. **Bypass en CLI:** `speedia-cli detect --engine-bin <ruta>`, `plan --engine-bin <ruta>` y `bench --bench-bin <ruta>` (`main.rs:425-428, 476-477, 1632`) ejecutan `discover_llama_binary(Some(bin))` -> `probe_engine_devices` / `probe_fit_capability` sin verificar aceptación. En `bench`, `gather_hardware` (`1632`) ejecuta el binario no aceptado **antes** de que `resolve_bench_binary` lo bloquee.
  3. **Verificación *fail-open* y huecos en el manifiesto:** Tanto `verify_engine_execution_allowed` (`discovery.rs:275-277`) como `verify_bench_execution_allowed` (`bench.rs:136-138`) hacen:
     ```rust
     let Ok(manifest) = load_installed_manifest(paths) else {
         return Ok(());
     };
     ```
     Si `installed_engines.json` está corrupto, truncado (nótese que `save_installed_manifest` en `download.rs:594` usa `std::fs::write`, no escritura atómica) o temporalmente bloqueado, se **permite** ejecutar cualquier binario no aceptado. Además, si SpeedIA muere entre la extracción a `install_dir` (`download.rs:688`) y la escritura del manifiesto (`download.rs:719`), el ejecutable queda dentro de `paths.engines_dir` sin registro y se permite ejecutar. Por último, `verify_engine_execution_allowed` solo compara `entry_canon == target_canon` (`discovery.rs:285`, no `starts_with(&dir_canon)`), y añadir un binario gestionado no aceptado como `custom_binary_path` hace que `discover_engines` (`discovery.rs:167`) lo marque `accepted: true` y lo anteponga en `seen_paths`, eludiendo la comprobación de `resolve_active_server_binary(paths, None)` en `probe_engine`.
- **Cómo explotarlo o en qué condiciones falla:**
  Reproducible de forma determinista: ejecutar `speedia-cli engine download --backend cpu` (sin `--accept`) y abrir la app Tauri. De inmediato, `llama-server.exe` se ejecuta con `--version`, `--help` y `--list-devices` sin que el usuario haya pulsado "Aceptar". Igualmente, corromper `installed_engines.json` desactiva por completo el bloqueo de ejecución.
- **Recomendación concreta:**
  - Exigir verificación de aceptación en **todos** los puntos de ejecución de binarios (`probe_cached`, `preview_command`, `probe_llama_server`, `probe_engine_devices`, `probe_fit_capability`, `probe_llama_bench`, `spawn_server_process`, `LlamaBenchDriver`), o encapsular la ruta en un tipo `ApprovedEngineBinary` que solo pueda construirse tras validar aceptación.
  - Cambiar `verify_engine_execution_allowed` y `verify_bench_execution_allowed` a **fail-closed**: si `target_canon` reside bajo `paths.engines_dir` (resuelto canónicamente), denegar por defecto salvo que el manifiesto se cargue correctamente y exista una entrada cuyo `install_dir` contenga el binario con `accepted_by_user == true`.
  - Escribir `installed_engines.json` de forma atómica (`.tmp` + `sync_all` + `rename`) y no marcar `accepted: true` en `discover_engines` cuando `custom_binary_path` apunta a un directorio gestionado no aceptado.

---

### [H-03] Ausencia de exclusión mutua entre instancias, borrado destructivo de entradas ajenas en `restore_all()` y sobrescritura de journal corrupto

- **Severidad:** Alta
- **Archivo y línea:**
  - `crates/speedia-platform/src/safety.rs:101`, `208`, `225-235`, `633-772` (`restore_all`), `776-968` (`recover_on_startup`)
  - `crates/speedia-core/src/restore.rs:152-156` (`update_engine_pid`), `170-201` (`save_to_path`, `temp_journal_path`)
  - `src-tauri/Cargo.toml` (sin mecanismo de instancia única)
  - `crates/speedia-cli/src/main.rs:1150-1371`
- **Qué ocurre y evidencia:**
  No existe ningún mecanismo de bloqueo entre procesos (ni `tauri-plugin-single-instance`, ni Mutex nombrado en Windows, ni bloqueo de archivo sobre `restore.json`). `SystemGuard.io_lock` (`safety.rs:101`) solo serializa hilos dentro de un mismo proceso. Esto provoca cuatro fallos graves:
  1. **`restore_all()` revierte y elimina entradas pertenecientes a otras instancias activas (`safety.rs:698-755`):** Drena **todas** las entradas del `restore.json` compartido sin comprobar `entry.owner_pid == std::process::id()` ni si `entry.engine_pid` pertenece a otra instancia viva.
  2. **`update_engine_pid()` corrompe la propiedad de entradas ajenas (`restore.rs:152-156`):** Sobrescribe `entry.engine_pid` en todas las entradas del journal sin filtrar por `owner_pid`.
  3. **Colisión en archivo temporal fijo `restore.json.tmp` (`restore.rs:197-201`):** Dos procesos escribiendo a la vez pisan el mismo `.tmp` y fallan en `fs::rename` en Windows (`ERROR_SHARING_VIOLATION` / `ERROR_ACCESS_DENIED`).
  4. **Pérdida irreversible de la acción inversa ante `restore.json` ilegible/corrupto (`safety.rs:225-235`):**
     ```rust
     let mut journal = match RestoreJournal::load_from_path(&self.journal_path) {
         Ok(j) => j,
         Err(err) => {
             ...
             RestoreJournal::new()
         }
     };
     ```
     Si `restore.json` existe pero falla al cargarse (corrupción parcial o bloqueo momentáneo en Windows), `apply_for_engine` crea un `RestoreJournal::new()` vacío, sigue mutando el SO y sobrescribe `restore.json`, destruyendo el registro del plan de energía original.
- **Cómo explotarlo o en qué condiciones falla:**
  - **Dos instancias (GUI + GUI, o GUI + `speedia-cli run`):** La instancia A lanza `llama-server` (cambia Windows de *Equilibrado* a *Alto rendimiento* y escribe `restore.json`). La instancia B se abre (su `recover_on_startup` omite la entrada al ver el PID de A vivo) y luego se cierra (o lanza un segundo modelo en otro puerto y lo detiene): al ejecutar `restore_all()`, B restaura Windows a *Equilibrado*, degrada a `Normal` la prioridad del `llama-server` de A y borra `restore.json` mientras A sigue corriendo. Además, ambas instancias pueden ejecutar dos `llama-server` simultáneamente en puertos distintos, rompiendo la Invariante 11.
  - **Fallo transitorio al leer `restore.json`:** Si un antivirus o segunda instancia bloquea momentáneamente `restore.json` durante `apply_for_engine`, se pierde la entrada previa del journal y, si Windows ya estaba en *Alto rendimiento* de una sesión caída previa, SpeedIA no restaurará nunca *Equilibrado*.
- **Recomendación concreta:**
  - Añadir exclusión mutua entre procesos: un lock file exclusivo (`LockFileEx` / `fs2` sobre `restore.lock`) alrededor de toda lectura-modificación-escritura de `restore.json`, más un Mutex nombrado de Windows (y `tauri-plugin-single-instance` en la app Tauri) para impedir múltiples instancias del motor activas.
  - Asociar cada sesión a un `session_id` (UUID) + `owner_pid`, filtrar `restore_all()` y `update_engine_pid()` solo a la sesión propia, y no restaurar `PowerPlan` mientras existan entradas activas de otra sesión viva.
  - Usar nombres temporales únicos (`restore.<pid>.<nonce>.tmp`) para escritura atómica y, si `restore.json` existe pero falla al parsearse/leerse en `apply_for_engine`, **abortar la mutación del SO** y respaldar el archivo corrupto en lugar de sobrescribirlo.

---

### [H-04] Condiciones de carrera en `EngineManager` (`start`/`stop`/`restart`) y ejecución simultánea de `llama-server` + `llama-bench`

- **Severidad:** Alta
- **Archivo y línea:**
  - `crates/speedia-engine/src/manager.rs:125-134`, `261-375`, `447-461`, `560-608`, `654-694`, `718-785`
  - `src-tauri/src/lib.rs:541-612`, `767-857`, `1026-1039`, `1208-1303`, `1472-1545`
  - `src-tauri/src/tray.rs:416-464`
- **Qué ocurre y evidencia:**
  1. **Ausencia de serialización en `EngineManager`:** `start()`, `stop()` y `restart()` no comparten un mutex de ciclo de vida. En `start()` (`manager.rs:273-336`), `self.state` se libera entre `self.stop()` (`273`), `spawn_server_process()` (`290`), la actualización de `state` (`303-322`), `apply_for_engine()` (`324`, que ejecuta subprocesos `powercfg` durante cientos de ms) y `spawn_supervisor()` (`335`). En Tauri, todos los comandos de motor y los eventos de bandeja (`TRAY_ID_TOGGLE_ENGINE`, `TRAY_ID_QUIT`, cambio de perfil) se ejecutan concurrentemente en hilos `spawn_blocking`.
     - Si `stop()` se ejecuta mientras `start()` está detenido en `apply_for_engine()` (`324`), `stop()` puede ejecutar `restore_all()` antes de que `apply_for_engine()` adquiera `io_lock`; acto seguido `apply_for_engine()` cambia Windows a *Alto rendimiento* y escribe `restore.json` para un proceso que ya fue matado, dejando el sistema alterado tras detener el motor.
     - Si dos `start()` se solapan, ambos llegan a `spawn_supervisor()` (`447-461`), donde `*sup_guard = Some(handle)` (`459`) descarta el `JoinHandle` anterior sin hacer `join()`, dejando **dos hilos supervisores simultáneos** compitiendo sobre el mismo `ManagerState`.
     - En `supervisor_loop` (`562-569` y `654-669`), tras esperar 50ms (`mlock`) o el backoff (`auto_restart`), no se re-verifica `stop_requested` bajo el mismo lock que el spawn; y al detectar `stop_requested` después (`587-589`, `683-685`), solo se hace `drop(new_job)` sin `new_child.kill()`/`wait()` (dejando un proceso huérfano fuera de Windows y terminación sin `wait` en Windows). En `722` y `778` (timeout/inactividad) tampoco se comprueba `!guard.stop_requested` antes de sobreescribir el estado.
  2. **Coexistencia simultánea de `llama-server` y `llama-bench`:** `start_autotune` (`src-tauri/src/lib.rs:1474-1486`) intenta parar `llama-server` al arrancar (ignorando el `Err` si `stop()` falla), pero mientras el autotune corre (hasta 10 minutos), ningún comando de arranque del servidor (`start_engine`, `launch_with_profile`, `restart_engine`, `set_active_profile`, `switch_profile_from_tray`, `launch_active_profile_from_tray`) comprueba si `state.tuner` está en `TunerStateKind::Running`.
- **Cómo explotarlo o en qué condiciones falla:**
  - Hacer clic en "Iniciar" desde la bandeja (o cambiar de perfil en la bandeja) mientras el usuario está ejecutando "Optimizar" en la ventana: ambos procesos (`llama-bench` y `llama-server`) cargan el modelo en RAM/VRAM al mismo tiempo, violando la Invariante 11, provocando OOM y falseando los benchmarks.
  - Hacer clic en "Salir" desde la bandeja o "Detener" justo al pulsar "Iniciar" / cambiar rápido de perfil en bandeja: carrera entre `start()` y `stop()` que puede dejar el plan de energía cambiado sin servidor activo o dos hilos supervisores vivos.
- **Recomendación concreta:**
  - Incorporar `lifecycle_lock: Mutex<()>` en `EngineManager` que cubra `start()`, `stop()` y `restart()` completos, y en `spawn_supervisor()` hacer `join()` defensivo de cualquier handle previo.
  - En `AppEngineState`, impedir el arranque de `llama-server` mientras `tuner.snapshot().state == TunerStateKind::Running` (devolviendo un error claro o cancelando y esperando al tuner), y abortar `start_autotune` si `manager.stop()` falla.
  - En `supervisor_loop`, comprobar `stop_requested` antes de spawnear y llamar explícitamente a `new_child.kill()` + `new_child.wait()` antes de `drop(new_job)`.

---

### [H-05] Lectores de `stdout`/`stderr` terminan prematuramente ante bytes no UTF-8 (`BufRead::read_line`), perdiendo logs/JSON y causando `ERROR_BROKEN_PIPE`

- **Severidad:** Alta
- **Archivo y línea:**
  - `crates/speedia-engine/src/logs.rs:213-240` (`spawn_pipe_readers`)
  - `crates/speedia-engine/src/bench.rs:395-410` (`read_pipe_all`)
- **Qué ocurre y evidencia:**
  Los hilos lectores de pipes de `llama-server` (`logs.rs:216, 232`) y de `llama-bench` (`bench.rs:402`) usan `BufRead::read_line(&mut String)`:
  ```rust
  // crates/speedia-engine/src/logs.rs:216
  while let Ok(bytes) = reader.read_line(&mut line) { ... }

  // crates/speedia-engine/src/bench.rs:402
  while let Ok(n) = buf.read_line(&mut line) { ... }
  ```
  `BufRead::read_line` devuelve `Err(io::ErrorKind::InvalidData)` si el stream contiene cualquier byte que no forme UTF-8 válido. Al recibir `Err`, el bucle `while let Ok(...)` sale inmediatamente y el hilo termina, cerrando el extremo de lectura del pipe mientras el subproceso sigue ejecutándose. Además, ni `logs.rs` ni `bench.rs` acotan la longitud de línea ni el total acumulado en `read_pipe_all` (posible consumo ilimitado de RAM si el subproceso emite datos masivos sin salto de línea).
- **Cómo explotarlo o en qué condiciones falla:**
  En Windows con configuración regional no ASCII (p. ej. español CP850/CP1252, japonés, etc.), basta que `llama-server` o `llama-bench` imprima una ruta de archivo, mensaje de error del SO/CRT, nombre de dispositivo GPU o metadato GGUF con bytes no UTF-8:
  - En `llama-server`: el hilo lector muere, se pierden todos los logs restantes (incluidos mensajes de fallo de `mlock`), y escrituras posteriores del motor reciben `ERROR_BROKEN_PIPE` (o `SIGPIPE` en Unix), pudiendo abortar el servidor.
  - En `llama-bench`: si aparece un byte no UTF-8 en `stdout` antes del array JSON, `read_pipe_all` trunca `stdout` y `parse_llama_bench_json` falla con `InvalidOutput` en todos los trials.
- **Recomendación concreta:**
  Reemplazar `read_line(&mut String)` por lectura en bytes (`read_until(b'\n', &mut Vec<u8>)` con límite máximo por línea, p. ej. 64 KiB, y tope total en `read_pipe_all`, p. ej. 8 MiB), convirtiendo con `String::from_utf8_lossy` y continuando hasta recibir `Ok(0)` (EOF).

---

### [H-06] Resolución insegura de `powercfg` (riesgo de secuestro de binario en modo portable) y decodificación UTF-8 errónea de salida OEM

- **Severidad:** Alta
- **Archivo y línea:**
  - `crates/speedia-platform/src/windows.rs:107-121` (`select_high_performance_plan_id`), `323-350` (`run_powercfg`)
- **Qué ocurre y evidencia:**
  1. **Ruta no cualificada (`windows.rs:324`):** `Command::new("powercfg")` depende de la búsqueda de ejecutables de Windows (`CreateProcessW` / `SearchPathW`), que busca en primer lugar en el **directorio del ejecutable** (`speedia.exe`), luego en el directorio de trabajo actual y después en `System32`/`PATH`. En modo portable (`SpeedIA-0.1.0-windows-x64-portable`, frecuentemente descomprimido en `Descargas` u otra carpeta con permisos de escritura), un archivo `powercfg.exe` colocado junto a `speedia.exe` o en el directorio actual se ejecutará en lugar de `C:\Windows\System32\powercfg.exe`.
  2. **Decodificación UTF-8 sobre salida en página de códigos OEM (`windows.rs:332-333`):** `powercfg.exe` imprime texto en la página de códigos OEM de la consola Windows (p. ej. CP850 en Windows en español), no en UTF-8. Al ejecutar `String::from_utf8` con fallback `from_utf8_lossy`, caracteres acentuados como `á` (`0xA0` en CP850) se sustituyen por `\u{FFFD}`, convirtiendo `"Máximo rendimiento"` en `"M\u{FFFD}ximo rendimiento"`. Esto impide que `select_high_performance_plan_id` (`windows.rs:111`) reconozca planes personalizados/OEM por nombre acentuado y corrompe los nombres mostrados en la UI y persistidos en `restore.json`.
  3. **Ausencia de timeout:** `Command::output()` bloquea indefinidamente si `powercfg` se cuelga, bloqueando `SystemGuard.io_lock`, el inicio/parada del motor y el cierre de la aplicación.
- **Cómo explotarlo o en qué condiciones falla:**
  - **Seguridad (binary planting):** En modo portable dentro de una carpeta compartida o `Descargas` que contenga un `powercfg.exe` malicioso, SpeedIA lo ejecuta automáticamente al abrir la app (en `get_system_safety_status` y `recover_on_startup`) y en cada transición de estado del motor.
  - **Corrección (Windows localizado):** En Windows en español con un plan OEM llamado `"Máximo rendimiento"` (con GUID propio distinto del estándar), `select_high_performance_plan_id` devuelve `None` (falso `PowerPlanMissing`) porque el carácter `á` fue reemplazado por `\u{FFFD}`.
- **Recomendación concreta:**
  Migrar las consultas y cambios de plan de energía a las APIs Win32 nativas de `powrprof.dll` (`PowerGetActiveScheme`, `PowerSetActiveScheme`, `PowerEnumerate`, `PowerReadFriendlyName` en UTF-16), lo cual elimina de raíz la ejecución de subprocesos externos, el binary planting y los problemas de codificación OEM. Si se mantiene `powercfg` temporalmente, resolverlo con ruta absoluta vía `GetSystemDirectoryW` (`%SystemRoot%\System32\powercfg.exe`), añadir timeout y decodificar con `GetOEMCP()` + `MultiByteToWideChar`.

---

### [H-07] Identificación de procesos solo por PID en `restore.json`, falso positivo por `ERROR_ACCESS_DENIED`/`STILL_ACTIVE` y validación incompleta del journal

- **Severidad:** Media
- **Archivo y línea:**
  - `crates/speedia-core/src/restore.rs:69-75`, `100-121`, `159-167`
  - `crates/speedia-platform/src/windows.rs:444-460` (`check_process_running`)
  - `crates/speedia-platform/src/safety.rs:700-717` (`restore_all`), `885-900`, `939-947` (`recover_on_startup`)
- **Qué ocurre y evidencia:**
  1. `RestoreEntry` únicamente guarda `owner_pid` y `engine_pid` (`u32`), sin tiempo de creación del proceso (`GetProcessTimes`) ni nombre/ruta de imagen (`QueryFullProcessImageNameW`).
  2. En `windows.rs:444-460`:
     ```rust
     match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
         Ok(handle) => {
             ...
             unsafe { GetExitCodeProcess(handle.0, &mut exit_code) }.is_ok()
                 && exit_code == STILL_ACTIVE.0 as u32
         }
         Err(err) => err.code() == ERROR_ACCESS_DENIED.to_hresult(),
     }
     ```
     - Si tras un crash o reinicio Windows recicla el antiguo `engine_pid` asignándolo a cualquier proceso activo —incluyendo un servicio SYSTEM/PPL donde `OpenProcess` devuelve `ERROR_ACCESS_DENIED` (`línea 458`)—, `check_process_running` devuelve `true` y `recover_on_startup()` (`safety.rs:886-900`) **omite restaurar el plan de energía indefinidamente** (fallo de Invariante 2).
     - En `restore_all()` (`safety.rs:705-707`), como `terminate_process_locked` (`manager.rs:869-872`) ya cerró el `Child` antes de `restore_all()`, Windows ya puede reciclar el PID; si ocurre, SpeedIA invoca `SetPriorityClass` sobre un proceso ajeno.
     - Además, un proceso que termine con código de salida `259` (`STILL_ACTIVE`) provoca falso positivo en `GetExitCodeProcess`.
  3. `RestoreJournal::validate()` (`restore.rs:100-121`) **no valida formato GUID** en `original_plan_id`/`target_plan_id` (solo no vacío; la validación GUID solo existe en `windows.rs:368`), no rechaza `pid == 0` ni acota el tamaño máximo del archivo en `load_from_path()`. En `restore_all()` (`safety.rs:700-707`), un `restore.json` manipulado con `ProcessPriority { pid: <PID ajeno>, original_priority: "high" }` eleva a `HIGH` la prioridad de cualquier proceso del usuario. En `recover_on_startup()` (`safety.rs:886, 939`), se comprueba si sigue vivo `entry.engine_pid` en lugar de `action.pid` para entradas `ProcessPriority`.
- **Cómo explotarlo o en qué condiciones falla:**
  Tras un apagón/reinicio o muerte abrupta de SpeedIA, si el PID registrado es reutilizado por un proceso del sistema (muy frecuente con PIDs bajos tras reinicio), `recover_on_startup()` emite `RecoverySkippedActiveEngine` y deja Windows en *Alto rendimiento* de forma permanente hasta que ese proceso ajeno muera.
- **Recomendación concreta:**
  - Persistir `engine_process_created_at_100ns` (`GetProcessTimes`) e imagen esperada junto al PID en `RestoreEntry`.
  - Sustituir `GetExitCodeProcess == STILL_ACTIVE` por `WaitForSingleObject(handle, 0) == WAIT_TIMEOUT`, comprobar coincidencia del tiempo de creación, y tratar `ERROR_ACCESS_DENIED` como "no es nuestro proceso `llama-server`".
  - Validar formato GUID estricto, `pid > 0` y límite de tamaño de archivo (p. ej. 64 KiB) directamente en `RestoreJournal::load_from_path`/`validate()`, y en `restore_all()` verificar `action.pid` e impedir elevar la prioridad por encima de la actual.

---

### [H-08] Ventana de carrera en asignación al Job Object, fallo silencioso en `llama-bench` (`.ok()`) y sondeos sin Job Object ni timeout

- **Severidad:** Media
- **Archivo y línea:**
  - `crates/speedia-engine/src/job_object.rs:19-33`, `72-100`
  - `crates/speedia-engine/src/manager.rs:845-865` (`spawn_server_process`)
  - `crates/speedia-engine/src/bench.rs:191-233` (`run_simple_capture`), `278-281` (`execute_once`), `309-315`
  - `crates/speedia-engine/src/probe.rs:183-250`
  - `src-tauri/src/lib.rs:1828-1836`
- **Qué ocurre y evidencia:**
  1. **Fallo silencioso de Job Object en `llama-bench` (`bench.rs:281`):** `let job_guard = ProcessJobGuard::attach(&child).ok();` ignora en silencio cualquier fallo de `CreateJobObjectW`/`SetInformationJobObject`/`AssignProcessToJobObject`. Si falla, `llama-bench` corre sin `KILL_ON_JOB_CLOSE` y queda huérfano si SpeedIA muere o se cierra (además, `RunEvent::Exit` en `src-tauri/src/lib.rs:1832` activa `cancel_flag` pero no espera al hilo detached del autotuner).
  2. **Ventana de carrera `spawn()` -> `AssignProcessToJobObject`:** Tanto `manager.rs:845-852` como `bench.rs:278-281` lanzan el proceso ya en ejecución (sin `CREATE_SUSPENDED` ni `PROC_THREAD_ATTRIBUTE_JOB_LIST`). Si SpeedIA cae en esa ventana o el hijo crea un nieto antes de asignarse, el proceso escapa al Job Object. Además, en `manager.rs:852-863`, si `ProcessJobGuard::attach` falla (por ejemplo en un entorno con Job padre restrictivo o porque el hijo salió inmediatamente), se mata al hijo **antes** de crear los lectores de pipes (`863`), perdiendo todo `stderr` y rompiendo el diagnóstico y el fallback de `mlock`.
  3. **Subprocesos de sondeo sin Job Object ni timeout (`probe.rs:183-250`, `bench.rs:191-233`):** `--version`, `--help` y `--list-devices` usan `cmd.output()` sin Job Object, sin timeout y sin comprobar `cancel_flag`.
  4. En `bench.rs:309-315`, ante error de `try_wait()`, se hace `child.kill()` y `drop(job_guard)` pero se omite `child.wait()` y `join()` de `stdout_handle`/`stderr_handle`.
- **Cómo explotarlo o en qué condiciones falla:**
  - Si un driver Vulkan/CUDA/OpenCL se cuelga durante `llama-server --list-devices` o `llama-bench --list-devices`, el hilo de sondeo (o `start_autotune`) se bloquea permanentemente sin responder a `cancel_autotune`, y al matar SpeedIA el proceso colgado queda huérfano.
  - Si `AssignProcessToJobObject` falla para `llama-bench` (p. ej. bajo sandboxes/contenedores o límites de Job padre), el usuario no recibe aviso y al cerrar la app `llama-bench` continúa consumiendo RAM/VRAM y CPU/GPU.
- **Recomendación concreta:**
  - En `bench.rs:281`, no silenciar el error con `.ok()`: matar el hijo y retornar `BenchFailureKind::ProcessError` (igual que `manager.rs:854-858`).
  - Asignar el Job Object atómicamente en Windows mediante `CREATE_SUSPENDED` + `AssignProcessToJobObject` + `ResumeThread` (o `PROC_THREAD_ATTRIBUTE_JOB_LIST`).
  - Ejecutar todos los sondeos (`--version`, `--help`, `--list-devices`) bajo `ProcessJobGuard` con timeout acotado (p. ej. 15s) y comprobación de `cancel_flag`, y completar `wait()` + `join()` en `bench.rs:309-315`.

---

### [H-09] Desincronización de `dry-run` puede omitir la restauración real de Windows, y el perfil Ligero sobrescribe la prioridad global en `engine.json`

- **Severidad:** Media
- **Archivo y línea:**
  - `crates/speedia-platform/src/safety.rs:209-218`, `494-498`, `633-671`
  - `src-tauri/src/lib.rs:782-805` (`start_engine_blocking`), `889-911` (`update_system_safety_settings`), `1251-1285` (`launch_with_profile`)
  - `crates/speedia-engine/src/manager.rs:378-403` (`restart`)
  - `ui/src/components/SystemSafetyPanel.tsx:168-221`
- **Qué ocurre y evidencia:**
  1. **Omisión de restauración real por `simulated_pending` residual (`safety.rs:635-671`):** `apply_for_engine` evalúa `self.is_dry_run() || options.dry_run`, pero `restore_all()` solo evalúa `self.is_dry_run()` (`635`) y si `!simulated.is_empty()` (`642`) **retorna inmediatamente sin tocar `restore.json` ni Windows** (`658-669`). `SystemSafetyPanel.tsx` permite activar/desactivar el checkbox `dry_run` en cualquier momento, incluso con el motor en marcha.
  2. **Corrupción de la preferencia global de prioridad (`src-tauri/src/lib.rs:1251-1275` -> `789-800`):** Al lanzar el perfil integrado `builtin:lightweight` con un resultado cacheado del tuner, `launch_with_profile` establece `options.system_tuning.process_priority = ProcessPriority::Normal` (`1273`), y luego `start_engine_blocking` guarda `settings.process_priority = options.system_tuning.process_priority` en `engine.json` y en `SystemGuard` (`789-800`).
  3. **Opciones obsoletas al reiniciar (`manager.rs:396`):** `EngineManager::restart()` reutiliza el `active_options` guardado del arranque anterior, ignorando cambios posteriores de plan de energía, prioridad o `dry-run` realizados en `SystemSafetyPanel`.
- **Cómo explotarlo o en qué condiciones falla:**
  - **Secuencia para dejar Windows sin restaurar:** (1) Con `dry_run = true`, iniciar el motor (`simulated_pending` se llena); (2) desactivar `dry_run = false` en la UI y detener el motor (`restore_all` no limpia `simulated_pending`); (3) iniciar el motor ahora en modo real (cambia Windows a *Alto rendimiento* y escribe `restore.json`); (4) activar `dry_run = true` antes de detener; (5) detener el motor -> `restore_all()` ve `is_dry_run() == true && !simulated_pending.is_empty()`, simula la restauración y **deja Windows en Alto rendimiento y `restore.json` pendiente en disco**.
  - **Pérdida de prioridad preferida:** Lanzar `builtin:lightweight` tras un autotune cambia permanentemente la prioridad global del usuario de `above_normal` a `normal` para todos los perfiles posteriores (`Rápido`, `Contexto largo`).
- **Recomendación concreta:**
  - En `restore_all()`, restaurar siempre cualquier entrada real perteneciente a esta sesión que exista en `restore.json` (con independencia de si `dry_run` se activó después), limpiar `simulated_pending` al iniciar cualquier sesión real o cambiar `dry_run`, y deshabilitar el cambio de `dry_run` en la UI mientras el motor está activo.
  - En `start_engine_blocking`, no sobreescribir `settings.process_priority` en `engine.json` con overrides específicos de un perfil (como `builtin:lightweight`).
  - Recargar `LifecycleOptions`/`SystemTuningOptions` actuales al ejecutar `restart_engine`.

---

### [H-10] `supervisor_loop` ejecuta 3 procesos `powercfg.exe` bajo el mutex `EngineManager.state` y crea/destruye un runtime Tokio en cada sondeo HTTP

- **Severidad:** Media
- **Archivo y línea:**
  - `crates/speedia-engine/src/manager.rs:477-484`, `604`, `626`, `640`, `693`, `704`, `725`, `745`, `782`, `801-815`, `868-875` (`terminate_process_locked`), `985-1037` (`check_llama_health`, `check_llama_slots_busy`)
  - `src-tauri/src/lib.rs:1738-1758`, `832`, `1288`
  - `crates/speedia-platform/src/safety.rs:971-977`
- **Qué ocurre y evidencia:**
  1. **I/O bloqueante de subprocesos bajo lock:** En `supervisor_loop`, `emit(&guard)` (`manager.rs:477-484`) invoca `status_listener` **mientras mantiene bloqueado `state.lock()`** en 11 puntos distintos. En Tauri (`src-tauri/src/lib.rs:1743`), dicho listener llama de forma síncrona a `guard_for_status.snapshot()`, que lanza **3 procesos `powercfg.exe` secuenciales** (`/getactivescheme`, `/list`, y `/list` una segunda vez dentro de `high_performance_plan_id()` en `safety.rs:972-974`). Además, `start_engine` (`832`) y `launch_with_profile` (`1288`) emiten `system://safety-updated` otra vez justo después de `start()`, sumando 6 invocaciones de `powercfg.exe` por lanzamiento. De modo similar, `terminate_process_locked` (`manager.rs:868-875`) llama a `child.wait()` sin liberar `state.lock()`.
  2. **Creación continua de `reqwest::blocking::Client` (`manager.rs:988, 1020`):** Cada llamada a `check_llama_health` (cada 150ms al arrancar y cada 2s en ejecución) y `check_llama_slots_busy` (cada 500ms con `idle_timeout_secs`) construye y destruye un `reqwest::blocking::Client` nuevo. Internamente, cada `reqwest::blocking::Client` arranca un hilo dedicado con su propio runtime Tokio y pool de conexiones y lo destruye al salir de ámbito (2–6 creaciones/destrucciones de hilos por segundo).
- **Cómo explotarlo o en qué condiciones falla:**
  - En equipos lentos o si `powercfg` se retrasa, cualquier transición de estado congela todos los accesos a `EngineManager.state` (`get_engine_status`, `stop_engine`, bandeja), y cualquier futuro listener que llame a `manager.snapshot()` causaría un **deadlock inmediato**.
  - En ejecuciones prolongadas con `idle_timeout_secs` habilitado, el supervisor crea y destruye miles de hilos/runtimes Tokio por hora sin necesidad.
- **Recomendación concreta:**
  - Construir `EngineRuntimeSnapshot` bajo `state.lock()`, liberar el mutex y emitir `status_listener` fuera del lock (igual que ya hacen `start()` y `stop()`).
  - En `SystemGuard::snapshot()`, calcular `high_performance_plan_id` a partir de `available_power_plans` en lugar de ejecutar `powercfg /list` dos veces, y mover `child.wait()` fuera de `state.lock()`.
  - Instanciar un único `reqwest::blocking::Client` reutilizable dentro de `supervisor_loop`.

---

### [H-11] Descarga por inactividad (`idle_timeout`) mata `llama-server` durante inferencia activa si `/slots` no está habilitado y el health check no valida puerto propio

- **Severidad:** Media
- **Archivo y línea:**
  - `crates/speedia-engine/src/manager.rs:406-410` (`record_activity`), `730-786`, `1017-1037` (`check_llama_slots_busy`)
  - `crates/speedia-core/src/engine_config.rs:272-492` (`build_command` nunca emite `--slots`)
  - `tests/fixtures/fake_llama_server.rs:126-127`
- **Qué ocurre y evidencia:**
  1. Cuando `idle_timeout_secs` está activo, `supervisor_loop` depende exclusivamente de `check_llama_slots_busy(&host, port) == Some(true)` (`manager.rs:753`) para refrescar `last_activity` (`record_activity()` no se llama en ningún sitio del repositorio).
  2. `build_command()` jamás añade `--slots` al comando de `llama-server`. En compilaciones de `llama-server` donde el endpoint `/slots` está deshabilitado por defecto (o protegido con API key), `GET /slots` devuelve `501 Not Implemented` / `404` / `401`. `check_llama_slots_busy` devuelve `None` (`1026-1028`), que el bucle trata idénticamente a `Some(false)` (inactivo). (Los tests de integración no detectaron este fallo porque `fake_llama_server.rs:126-127` siempre responde `200 OK` a `/slots`.)
  3. Durante el arranque (`manager.rs:730-747`), si ya existe otro servidor en `host:port` respondiendo `200 OK` en `/health`, `supervisor_loop` marca el estado como `Running` incluso antes de detectar que el `llama-server` recién lanzado falló al enlazar el puerto.
- **Cómo explotarlo o en qué condiciones falla:**
  Un usuario activa `idle_timeout` (p. ej. 5 minutos) y ejecuta generación continua contra `llama-server` sin `--slots`: al cumplirse 5 minutos desde el arranque, SpeedIA interpreta erróneamente inactividad y **mata `llama-server` en medio de una generación activa**.
- **Recomendación concreta:**
  - Cuando `idle_timeout_secs.is_some()`, añadir `--slots` al comando si `supported_flags.supports("--slots")`; y si `GET /slots` devuelve `404`/`501`/`401` de forma sostenida, emitir una advertencia visible y suspender la descarga automática en lugar de asumir inactividad.
  - Verificar disponibilidad del puerto TCP en `host:port` antes de lanzar `llama-server` para fallar rápido con un mensaje claro si está ocupado.

---

### [H-12] Robustez del ciclo de vida de `llama-bench` y `start_autotune`: falsos OOM con `exit 0`, sin timeout por trial, y cierre abrupto/bloqueo permanente ante pánico

- **Severidad:** Media
- **Archivo y línea:**
  - `crates/speedia-engine/src/bench.rs:258-351`, `324-335`
  - `crates/speedia-core/src/tuner.rs:352-371` (`is_oom_output`), `1430`, `1583`
  - `src-tauri/src/lib.rs:1472-1628` (`start_autotune`), `1767-1787` (`WindowEvent::CloseRequested`), `1828-1836` (`RunEvent::Exit`)
- **Qué ocurre y evidencia:**
  1. **Falso positivo de OOM con código de salida 0 (`bench.rs:324-335` + `tuner.rs:363`):** `execute_once` comprueba `is_oom_output(&stderr, &stdout)` **antes** de comprobar `!exit_status.success()`, e `is_oom_output` busca subcadenas genéricas como `"memory allocation"`. Si un `llama-bench` real termina con éxito (`exit 0`) y JSON válido pero emite un log informativo (o ruta de modelo) que contenga `"memory allocation"`, el trial válido se descarta como `OutOfMemory`.
  2. **Sin timeout por trial individual (`tuner.rs:1430, 1583`):** Cada ejecución de `llama-bench` recibe como `deadline` el presupuesto total restante (por defecto 600s). Un único candidato malo que se cuelgue (p. ej. por thrashing de swap o cuelgue del driver GPU) consume todo el presupuesto de 10 minutos y aborta el autotune completo.
  3. **Cierre de ventana y pánico en `start_autotune` (`src-tauri/src/lib.rs:1472, 1767-1787`):** `WindowEvent::CloseRequested` solo minimiza a la bandeja si `llama-server` está activo; como `start_autotune` detuvo `llama-server`, cerrar la ventana durante una optimización termina la aplicación de golpe sin esperar a que el hilo detached guarde el checkpoint. Además, si el hilo de `start_autotune` sufre un pánico, no hay guarda RAII ni `catch_unwind`, por lo que `TunerController.snapshot.state` queda atascado permanentemente en `TunerStateKind::Running` bloqueando futuras optimizaciones.
- **Cómo explotarlo o en qué condiciones falla:**
  - Cualquier build real de `llama-bench` con mensajes de depuración de backend que contengan `"memory allocation"` fallará el baseline con error OOM pese a terminar con código 0.
  - Cerrar la ventana principal en mitad de una optimización de 5 minutos mata `llama-bench` sin guardar el trial en curso ni avisar al usuario.
- **Recomendación concreta:**
  - Comprobar `is_oom_output` solo cuando `!exit_status.success()` o cuando `parse_llama_bench_json` falle (como ya hace `bench.rs:380`), y sustituir `"memory allocation"` por patrones más específicos (p. ej. `"memory allocation failed"`).
  - Introducir un timeout máximo por trial individual (p. ej. 120s o configurable, acotado por `remaining_budget`).
  - Considerar `TunerStateKind::Running` en `CloseRequested`, proteger el hilo de `start_autotune` con un guarda RAII (`Drop`) que garantice salir del estado `Running` ante pánico, y esperar brevemente al `JoinHandle` en `RunEvent::Exit` tras activar `cancel_flag`.

---

### [H-13] Posible pánico por underflow en `Instant::now() - Duration::from_secs(10)` en `supervisor_loop`

- **Severidad:** Baja
- **Archivo y línea:**
  - `crates/speedia-engine/src/manager.rs:486-487`, `603`, `692`
- **Qué ocurre y evidencia:**
  `supervisor_loop` inicializa `last_health_check` y `last_slots_check` con `Instant::now() - Duration::from_secs(10)` (`486-487`, y de nuevo en `603` y `692`). En Rust, restar un `Duration` mayor que el valor del reloj monotónico del SO provoca `panic!` ("overflow when subtracting duration from instant").
- **Cómo explotarlo o en qué condiciones falla:**
  Si SpeedIA se lanza automáticamente en los primeros 10 segundos tras el arranque de Windows (o dentro de una VM/contenedor recién arrancado cuyo reloj monotónico inicia en 0), el hilo supervisor entra en pánico al iniciar: `llama-server` queda sin vigilancia de salud, sin `idle_timeout`, sin auto-reinicio y sin restauración automática del plan de energía si falla.
- **Recomendación concreta:**
  Usar `Option<Instant>` inicializado en `None` (interpretando `None` como "pendiente de primera comprobación") o `checked_sub`.

---

### [H-14] Detección frágil de fallos de `mlock`: escaneo de logs de sesiones anteriores y espera fija de 50 ms

- **Severidad:** Baja
- **Archivo y línea:**
  - `crates/speedia-engine/src/manager.rs:560-564`, `961-973` (`recent_logs_indicate_mlock_failure`)
  - `crates/speedia-engine/src/logs.rs:206-242` (`spawn_pipe_readers`)
- **Qué ocurre y evidencia:**
  `recent_logs_indicate_mlock_failure` lee `logs.read_since(None, 100)`, es decir, las últimas 100 líneas globales del buffer en memoria entre todas las ejecuciones previas. Además, `manager.rs:562` espera un tiempo fijo `sleep(Duration::from_millis(50))` esperando que los hilos lectores de `stderr` (cuyos `JoinHandle` fueron descartados en `spawn_pipe_readers`) hayan procesado el pipe.
- **Cómo explotarlo o en qué condiciones falla:**
  - **Falso positivo:** Si una ejecución anterior falló por `mlock` y dejó el mensaje en las últimas 100 líneas, una nueva ejecución con `mlock = true` que falle por otra causa (p. ej. archivo GGUF dañado) dispara un reintento espurio sin `--mlock`.
  - **Falso negativo:** Bajo alta carga de CPU/disco, si el hilo lector de `stderr` tarda más de 50 ms en vaciar el buffer tras la salida del proceso, no se detecta el error de `mlock` y no se ejecuta el fallback (degradación de Invariante 10).
- **Recomendación concreta:**
  Guardar `run_start_seq` al arrancar cada proceso en `ManagerState` y consultar `logs.read_since(Some(run_start_seq), 100)`. Conservar los `JoinHandle` de los lectores de pipes para esperar su fin (con límite corto tras el cierre del proceso) antes de inspeccionar los logs.

---

### [H-15] Reporte engañoso ante `restore.json` corrupto, silenciamiento de errores en rollback/prioridad y rotación de logs

- **Severidad:** Baja
- **Archivo y línea:**
  - `crates/speedia-platform/src/safety.rs:303`, `556`, `565`, `706`, `780-796`, `975-977`
  - `crates/speedia-cli/src/main.rs:924`
  - `crates/speedia-platform/src/windows.rs:435-441` (`query_process_priority`)
  - `crates/speedia-engine/src/logs.rs:283-311` (`rotate_files`)
- **Qué ocurre y evidencia:**
  1. Cuando `restore.json` está corrupto al arrancar, `recover_on_startup()` (`safety.rs:782-790`) devuelve `remaining_entries: 0`, `SystemGuard::snapshot()` (`975-977`) oculta el error con `.unwrap_or_default()` mostrando el journal como limpio (`pending_journal_entries: []`) en `SystemSafetyPanel`, y `speedia-cli system recover` (`main.rs:924`) retorna `ExitCode::SUCCESS`.
  2. En `restore_all()` (`safety.rs:706`), el resultado de `set_process_priority` se descarta con `let _ = ...` reportando éxito incondicional. En los rollbacks de `apply_for_engine` (`303`) y `journal_and_apply_priority` (`556, 565`), los errores al reescribir `restore.json` se descartan con `let _ = ...`, pudiendo dejar entradas fantasma en disco.
  3. `query_process_priority` (`windows.rs:435-441`) clasifica `BELOW_NORMAL_PRIORITY_CLASS` e `IDLE_PRIORITY_CLASS` como `ProcessPriority::Normal`.
  4. `rotate_files` (`logs.rs:305-310`) reinicia `inner.current_size = 0` aunque falle `fs::rename(&inner.log_path, &first)` (p. ej. archivo abierto en Windows), permitiendo que el archivo crezca por encima del límite de 5 MiB.
- **Cómo explotarlo o en qué condiciones falla:**
  Si `restore.json` se corrompe, scripts que invoquen `speedia-cli system recover` creen que la recuperación tuvo éxito (`exit 0`) y la UI indica "Journal limpio" en el panel de seguridad tras cerrar el banner inicial.
- **Recomendación concreta:**
  Añadir un campo `journal_error: Option<String>` a `RecoveryReport` y `SystemSafetySnapshot`, devolver `ExitCode::FAILURE` en CLI si `found_pending_entries && !recovered && skipped_active_pids.is_empty()`, registrar warnings cuando falle el rollback o `set_process_priority` en `restore_all()`, y solo poner `current_size = 0` tras confirmar el renombrado o truncado en `rotate_files`.

---

### [H-16] Observaciones operativas sobre plan de energía en batería, terminación brusca, `current_dir` en `llama-bench` y Job Object no-Windows

- **Severidad:** Informativa
- **Archivo y línea:**
  - `crates/speedia-platform/src/safety.rs:238-352`
  - `crates/speedia-engine/src/manager.rs:840-842`, `868-875`
  - `crates/speedia-engine/src/bench.rs:196-198`, `271-276`
  - `crates/speedia-engine/src/probe.rs:184-186`, `210-212`, `238-240`
  - `crates/speedia-engine/src/job_object.rs:27-38`
- **Qué ocurre y evidencia:**
  1. `apply_for_engine` cambia el plan a *Alto rendimiento* sin comprobar `platform.power_source()`; en laptops en batería puede disparar el consumo si el usuario no desmarca manualmente la opción.
  2. `terminate_process_locked` termina `llama-server` directamente con `child.kill()` (`TerminateProcess` en Windows), sin intento breve de apagado ordenado.
  3. `spawn_server_process` (`manager.rs:840-842`) fija `cmd.current_dir(parent)` al directorio del binario, pero `LlamaBenchDriver::execute_once` (`bench.rs:271-276`) y los sondeos (`bench.rs:196`, `probe.rs:184`) no lo hacen; en compilaciones de `llama.cpp` que carguen bibliotecas de backend relativas al CWD esto podría provocar inconsistencias entre `llama-server` y `llama-bench`.
  4. `ProcessJobGuard` es un *no-op* fuera de Windows (`job_object.rs:27-38`). Aunque Linux/macOS corresponden a la Etapa 8 (aún no implementada), conviene no perderlo de vista ya que `EngineManager` y `LlamaBenchDriver` ya compilan y corren en esos SO sin `PR_SET_PDEATHSIG` ni grupos de procesos (`killpg`).
- **Recomendación concreta:**
  Valorar mostrar aviso o desactivar el cambio automático de plan de energía cuando `power_source() == Battery`, alinear `cmd.current_dir(parent)` en `bench.rs` y `probe.rs`, y planificar la contención de procesos Unix (`killpg`/`PR_SET_PDEATHSIG`) en Etapa 8.

---

## 3. Evaluación de invariantes (Sección 7)

| # | Invariante | Estado (Pasada 1) | Justificación y evidencia |
| --- | --- | --- | --- |
| 1 | **Reversibilidad** (journal escrito antes de mutar el SO) | **Se incumple** | En el flujo nominal mono-instancia se cumple (`safety.rs:275->285`, `533->545`). Se incumple porque `apply_for_engine` sobrescribe un `restore.json` corrupto/ilegible y continúa mutando el SO (`safety.rs:225-235`), por carreras `start`/`stop` sin lock en `EngineManager` (`H-04`), por borrado de entradas ajenas en `restore_all()` multi-instancia (`H-03`), y por omisión de restauración al alternar `dry_run` en caliente (`H-09`). |
| 2 | **Restauración tras fallo** (recuperar al reabrir y avisar) | **Se incumple** | En el caso nominal con PID muerto funciona (`src-tauri/src/lib.rs:1689`, `App.tsx:940-979`). Falla ante reciclaje de PID tras crash/reinicio —especialmente con `ERROR_ACCESS_DENIED` devuelto como `true` en `windows.rs:458` (`H-07`)— y ante `restore.json` corrupto donde `snapshot()` lo reporta limpio y la CLI retorna éxito (`H-15`). |
| 3 | **Sin procesos huérfanos** (Job Object kill-on-close en Windows) | **Se incumple** | `llama-server` usa `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` (`job_object.rs:79`, `manager.rs:852`), pero `LlamaBenchDriver` ignora silenciosamente el fallo con `.ok()` (`bench.rs:281`), existe ventana de carrera `spawn -> attach` sin `CREATE_SUSPENDED`, y los sondeos (`probe.rs`, `bench.rs:191-233`) no usan Job Object ni timeout (`H-08`). (Fuera de Windows es *no-op*, Etapa 8 pendiente.) |
| 4 | **Solo local** (`llama-server` y panel web solo en `127.0.0.1`) | **Se incumple** | El panel web aún no está implementado (Etapa 7). Para `llama-server`, `EngineConfig.extra_args` permite inyectar `--host 0.0.0.0` desde un perfil importado o IPC sobrescribiendo `--host 127.0.0.1` (`H-01`). Además, el validador acepta `localhost` y `::1` (`engine_config.rs:123`), no solo `127.0.0.1`. |
| 5 | **Sin telemetría** (sin red salvo descargas iniciadas por el usuario) | **No se puede determinar** | Una auditoría completa de red/dependencias/UI/descargas está fuera de la pasada 1. En lo revisado en esta pasada no se encontró telemetría propia (el cliente de `manager.rs` usa loopback con `.no_proxy()`), **pero** `extra_args` (`H-01`) permite que un perfil malicioso inyecte flags como `--hf-repo`/`--model-url` que hacen que `llama-server` abra conexiones salientes. |
| 6 | **Sin ejecución no confirmada** (binario descargado requiere aceptación explícita) | **Se incumple** | La GUI ejecuta automáticamente binarios descargados con `accepted_by_user: false` vía `preview_engine_command`, `list_profiles` y `get_tuner_status` (`src-tauri/src/lib.rs:296, 320, 388, 1331`); la CLI los ejecuta en `detect`/`plan`/`bench --bench-bin`; y `verify_engine_execution_allowed`/`verify_bench_execution_allowed` son *fail-open* ante fallo del manifiesto (`H-02`). |
| 7 | **Argumentos seguros** (nunca concatenación de texto para un shell) | **Se cumple** | Verificado en todos los `Command::new` del repositorio (`manager.rs:834`, `bench.rs:196, 271`, `probe.rs:184, 210, 238`, `windows.rs:324`): todos pasan vectores de argumentos directamente sin shell (`cmd /C` solo existe en `#[cfg(test)]`). Nota: aunque no hay inyección de shell, sí existe inyección de flags vía `extra_args` (`H-01`) y secuestro de `powercfg` por ruta relativa (`H-06`). |
| 8 | **Entradas no confiables** (GGUF, perfiles, red, journal validados) | **Se incumple** | En el alcance de la pasada 1: perfiles importados aceptan `extra_args` arbitrarios y no validan rangos máximos del catálogo (`H-01`); `RestoreJournal::validate()` no valida formato GUID, `pid > 0` ni tamaño máximo de archivo (`H-07`). (GGUF y respuestas de red quedan para pasadas posteriores.) |
| 9 | **Prioridad acotada** (nunca `REALTIME`) | **Se cumple** | `ProcessPriority` solo admite `Normal`, `AboveNormal` y `High` (`restore.rs:31-36`), `windows.rs:377-383` nunca importa ni usa `REALTIME_PRIORITY_CLASS`, y tanto serde como clap y la UI rechazan `"realtime"`. |
| 10 | **Degradación segura** (fallos de detectores/`mlock`/plan continúan con aviso y sin panic) | **Se incumple** | El manejo de plan ausente (Modern Standby), error de `powercfg`, error de prioridad y plataformas no soportadas degrada correctamente. Sin embargo, en la pasada 1 se incumple por posible `panic!` en `Instant::now() - Duration::from_secs(10)` (`H-13`), sobrescritura destructiva de journal corrupto (`H-03`), fragilidad del fallback de `mlock` ante bytes no UTF-8/`sleep(50ms)` (`H-05`, `H-14`) y bloqueo permanente de `TunerController` ante pánico (`H-12`). (Detectores hardware/GPU/RAM quedan para otra pasada.) |
| 11 | **Un motor activo a la vez** (no se acumulan varios modelos cargados) | **Se incumple** | No hay bloqueo que impida iniciar `llama-server` mientras `llama-bench` está corriendo (`H-04`), llamadas concurrentes a `EngineManager::start` no están serializadas (`H-04`), y no existe exclusión entre múltiples instancias de SpeedIA (GUI/CLI) (`H-03`). |
| 12 | **Muestreo acotado** (telemetría solo con panel visible o motor activo) | **No se puede determinar** | La telemetría completa corresponde a la Etapa 6 (no implementada). En lo implementado y revisado en la pasada 1, `supervisor_loop` solo consulta `/health` y `/slots` mientras el motor está activo y no se detectaron timers (`setInterval`) en `ui/src/`, por lo que la parte actual no muestrea en reposo; no obstante, cada evento de estado dispara 3 consultas síncronas de `powercfg` (`H-10`). |

---

## 4. Qué hace el código que `CONTEXTO_AUDITORIA_SpeedIA.md` no menciona

En el alcance revisado en la pasada 1, el código implementa los siguientes comportamientos no documentados (o distintos de lo descrito) en `CONTEXTO_AUDITORIA_SpeedIA.md`:

1. **Permite `localhost` y `::1` además de `127.0.0.1`:** El documento indica exclusivamente `127.0.0.1` en secciones 4, 5, 6 y 7, pero `engine_config.rs:123`, `traits.rs:63` y `param_catalog.json:336-349` aceptan también `localhost` y `::1`.
2. **Acepta argumentos arbitrarios mediante `extra_args`:** `EngineConfig.extra_args` (`engine_config.rs:80, 479-486`) y `EngineLaunchRequest.extra_args` (`traits.rs:46`) contradicen la sección 6 del documento ("solo se aceptan parámetros del catálogo, nunca argumentos arbitrarios").
3. **Descubre y ejecuta `llama-cli` además de `llama-server` y `llama-bench`:** La sección 5 solo enumera `llama-server`, `llama-bench` y `powercfg` como procesos externos, pero `discover_llama_binary()` (`probe.rs:64-66`) también busca `llama-cli(.exe)` en `PATH` y lo ejecuta con `--help` y `--list-devices` en `probe_engine_devices()` / `probe_fit_capability()`.
4. **Sondeo automático de binarios (`--version`, `--help`, `--list-devices`) al abrir la app o previsualizar comandos:** El documento no indica que abrir la ventana, cambiar de modelo/perfil o previsualizar comandos lanza subprocesos del binario seleccionado (y actualmente incluso sin aceptación previa, `H-02`).
5. **Sondeo HTTP continuo a `/health` y `/slots` de `llama-server`:** `manager.rs:730-818, 985-1037` consulta `GET /health` cada 150ms (arranque) y cada 2s (activo), y `GET /slots` cada 500ms cuando hay `idle_timeout_secs`.
6. **Auto-reinicio configurable con backoff (`AutoRestartConfig`) y reintento automático de `mlock`:** `manager.rs:36-50, 542-709` relanza `llama-server` automáticamente tras un crash hasta `max_attempts` y reintenta sin `--mlock` analizando palabras clave en logs, actualizando `engine_pid` y reaplicando prioridad en `restore.json`.
7. **Selección de "Ultimate Performance" y planes OEM por subcadena, incluso en batería:** `windows.rs:9, 92-121` selecciona también `Ultimate Performance` (`e9a42b02-...`) o coincidencias de texto localizadas, y `safety.rs:238-352` aplica el cambio aunque el equipo esté funcionando con batería.
8. **Modo `dry-run` global persistente en `engine.json` (`system_dry_run`):** El documento solo cita `--system-dry-run` en CLI (sección 11), pero el código persiste un modo `dry-run` global en `engine.json` y mantiene un log de simulación en memoria (`SystemSafetySnapshot.dry_run_log`).
9. **Cerrar la ventana principal oculta a la bandeja sin detener el motor ni revertir el sistema:** `src-tauri/src/lib.rs:1767-1787` intercepta `WindowEvent::CloseRequested` cuando `llama-server` está activo y oculta la ventana en lugar de cerrar la app y revertir Windows (solo "Salir de SpeedIA" en bandeja o cerrar con el motor detenido dispara `RunEvent::Exit`).
10. **Archivos de estado adicionales y fallback a `%TEMP%\speedia`:** Además de los descritos en sección 5, `paths.rs:43, 95-127` gestiona `installed_engines.json`, `engine.json`, `profiles.json` y `tuner_checkpoint.json`, y usa `%TEMP%\speedia` como respaldo si falla `ProjectDirs::from`.
11. **Efectos secundarios en configuración al lanzar `builtin:lightweight` o terminar el autotune:** `launch_with_profile` (`src-tauri/src/lib.rs:1251-1275 -> 789`) sobrescribe `process_priority` global en `engine.json` a `normal`, y `start_autotune` (`1474-1486, 1558-1577`) detiene automáticamente cualquier `llama-server` activo y modifica `active_profile_id` en `profiles.json` al completarse.
12. **Uso de WMI (`Win32_PhysicalMemory`) y DXGI (`CreateDXGIFactory1`):** Presentes en `crates/speedia-platform/src/windows.rs:494-596` (no auditados en detalle en esta pasada).

---

## 5. Limitaciones de verificación en esta pasada

- La auditoría de esta pasada se basó en **inspección estática completa del código fuente** de los módulos del alcance; no se modificó ningún archivo del repositorio ni se ejecutaron pruebas destructivas contra el sistema operativo ni contra un modelo GGUF real.
- Tal como indica la sección 12 de `CONTEXTO_AUDITORIA_SpeedIA.md`, el comportamiento frente a `llama-bench` real con un modelo GGUF real y el cambio real de plan de energía en una máquina con plan "Alto rendimiento" activo no pudieron observarse en ejecución en vivo, por lo que hallazgos como `H-06` (codificación OEM de `powercfg`), `H-11` (`/slots` en builds reales de `llama-server`) y `H-12` (falsos positivos de `is_oom_output` con `exit 0`) se fundamentan en el análisis exacto del código fuente y el comportamiento documentado de las APIs de Windows/Rust.
