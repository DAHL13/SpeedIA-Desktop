# Informe de Auditoría de Software y Seguridad — SpeedIA (Pasada 5: Ollama, Linux y macOS)

- **Commit auditado:** `38eea169544e1e1ff179b097a1182e98954a31fc`
- **Documento de referencia:** `docs/audit/CONTEXTO_AUDITORIA_SpeedIA.md` (v2, tras la Etapa 8)
- **Relación con auditorías previas:** Se revisaron `AUDITORIA_pasada_1.md` a `_3.md`, `AUDITORIA_verificacion.md`, `AUDITORIA_verificacion_2.md`, `CORRECCIONES_ESTADO.md` y `BACKLOG_AUDITORIA.md`. No se repiten hallazgos ya reportados; cuando un hallazgo nuevo afecta al mismo componente o representa una regresión/residuo en la capa Unix/Ollama, se cita el ID previo (`H-xx`, `V-xx`, `W-xx`, `UX-xx`).
- **Alcance de la pasada 5:**
  - Integración completa con Ollama (`crates/speedia-engine/src/ollama.rs`, `tests/ollama_integration.rs`, `tests/fixtures/fake_ollama.rs`, `manager.rs`, `discovery.rs`, `telemetry.rs`, `traits.rs`, `crates/speedia-core/src/engine_config.rs`, los 6 comandos IPC de Ollama y el manejo de bandeja en `src-tauri/src/{lib,tray}.rs`, subcomandos de Ollama en `crates/speedia-cli/src/main.rs`, y componentes UI `SimpleModePanel.tsx`, `EnginePanel.tsx`, `AdvancedParamsPanel.tsx`, `FirstRunWizard.tsx`, `TelemetryPanel.tsx`, `App.tsx`, `localize.ts`).
  - Contención de procesos Unix y código `unsafe` nuevo (`crates/speedia-engine/src/job_object.rs` y sus invocadores en `manager.rs`, `probe.rs`, `bench.rs`).
  - Adaptadores de plataforma Linux y macOS (`crates/speedia-platform/src/{linux,macos,safety,instance_lock,mock,lib,traits,hardware}.rs`, contrastados con `windows.rs`), parsers de `powerprofilesctl`, `pmset`, `system_profiler`, `sysctl` y `/bin/ps`, carga dinámica `dlopen`/`dlsym`/`dlclose` de `libnvidia-ml.so.1`, sysfs, y manejo de permisos/rutas (`crates/speedia-engine/src/paths.rs`, `crates/speedia-core/src/{restore,lib}.rs`).
- **Fuera de alcance:** Panel web local en profundidad (Pasada 4) y pipeline CI/release, scripts de empaquetado, escáner GGUF, documentación/glosario general (Pasada 6).

---

## 1. Resumen ejecutivo

La implementación de la Etapa 8 presenta decisiones de diseño acertadas en varias áreas críticas: ausencia total de invocaciones a shells (`sh -c`, `bash`, `cmd /C`) y de escalación de privilegios (`sudo`, `pkexec`, `osascript`), resolución de utilidades de Linux/macOS mediante rutas absolutas (`/usr/bin/powerprofilesctl`, `/usr/bin/pmset`, `/usr/sbin/system_profiler`, `/usr/sbin/sysctl`, `/bin/ps`), protección estricta de `restore.json` ante esquemas más nuevos (`CoreError::NewerSchema`) y errores de lectura/escritura (Invariantes 1, 20 y 21), restricción del host de Ollama a `127.0.0.1` con `OLLAMA_NO_CLOUD=1`, uso de diálogo nativo en Rust para `pick_ollama_binary` y ausencia de `.unwrap()` en código de producción dentro del alcance auditado.

Sin embargo, el análisis línea por línea del código `unsafe`, del ciclo de vida de procesos, de los adaptadores Unix y de la integración con Ollama revela **3 hallazgos de severidad Alta, 7 de severidad Media, 2 de severidad Baja y 1 Informativo** (`H5-01` a `H5-13`), con incumplimiento directo de las **invariantes 3 y 23** y cumplimiento solo parcial de las **invariantes 2, 8, 10 y 22**:

| Severidad | Cantidad | Hallazgos |
| --- | :---: | --- |
| Crítica | 0 | — |
| Alta | 3 | `H5-01`, `H5-02`, `H5-03` |
| Media | 7 | `H5-04`, `H5-05`, `H5-06`, `H5-07`, `H5-08`, `H5-09`, `H5-10` |
| Baja | 2 | `H5-11`, `H5-12` |
| Informativa | 1 | `H5-13` |

**Puntos más relevantes:**

1. **Riesgo de matar un grupo de procesos ajeno en Unix por reutilización de PID/PGID (`H5-01`, Alta — incumple Invariante 23):** Todos los llamadores de `ProcessJobGuard` (`manager.rs`, `probe.rs`, `bench.rs`) cosechan el proceso hijo (`child.wait()` / `child.try_wait()`) **antes** de soltar `job_guard`, lo que libera el PID/PGID antes de que `Drop` invoque `libc::kill(-pgid, SIGTERM)` y `SIGKILL`. Además, `ProcessJobGuard::attach` (público) asume sin comprobar que `child.id()` es líder de grupo.
2. **Ausencia de contención ante caída abrupta (`SIGKILL`/crash) en macOS y huecos con nietos en Linux (`H5-02`, Alta — incumple Invariante 3 en macOS):** `PR_SET_PDEATHSIG` solo existe bajo `#[cfg(target_os = "linux")]`; en macOS, si SpeedIA muere abruptamente, `Drop` no se ejecuta y `llama-server`/`ollama serve`/`llama-bench` quedan huérfanos indefinidamente. En Linux, `PR_SET_PDEATHSIG` no se hereda a nietos (p. ej. `ollama runner`).
3. **Herencia sin limpiar de variables `OLLAMA_*` del usuario y omisión de `EngineConfig::validate_parameters()` (`H5-03`, Alta — debilita Invariantes 8 y 22):** `spawn_process_with_env` hereda todo el entorno del usuario — incluyendo `OLLAMA_ORIGINS=*` (que abre la API local a cualquier página web en el navegador), `OLLAMA_MODELS` (sin validar UNC) y ajustes como `OLLAMA_KV_CACHE_TYPE`/`OLLAMA_FLASH_ATTENTION` que contradicen la vista previa — y ningún punto de entrada de Ollama valida `EngineConfig` contra los rangos del catálogo.
4. **Fallas operativas y de seguridad relevantes en Ollama y Unix (`H5-04` a `H5-10`, Media):** cliente HTTP del supervisor sin bloqueo de redirecciones ni acotado de cuerpo y riesgo de precargar modelos en un Ollama ajeno durante auto-restart (`H5-04`); `discover_ollama_binary(Some(explicit))` hace fallback silencioso a `PATH` (`H5-05`); escáner offline de manifiestos con contador `visited` solo en el 4.º nivel y comprobación *fail-open* de symlinks (`H5-06`); `setpriority(..., -5/-10)` falla siempre con `EACCES` sin privilegios en Linux y macOS en el perfil por defecto (`H5-07`); `SystemGuard::snapshot()` ignora el estado `Degraded` de `powerprofilesctl` (`H5-08`); `is_process_running` devuelve `true` ante `EPERM` en Linux/macOS (regresión de `H-07`) y macOS no descarta procesos zombi (`H5-09`); y pérdida de VRAM NVIDIA en Linux sysfs más deduplicación por nombre y `system_profiler` sin `LC_ALL=C` en macOS (`H5-10`).

---

## 2. Hallazgos detallados

### [H5-01] `ProcessJobGuard` en Unix invoca `kill(-pgid, SIGTERM/SIGKILL)` después de cosechar el PID (`wait`/`try_wait`), exponiendo grupos ajenos a muerte por reutilización de PID, y `attach()` asume sin validar liderazgo de grupo

- **Severidad:** Alta
- **Archivo y línea:**
  - `crates/speedia-engine/src/job_object.rs:48-58` (`ProcessJobGuard::attach`), `67-74` (`Drop`), `136-191` (`spawn_via_process_lifetime_thread`), `193-220` (`terminate_process_group`)
  - `crates/speedia-engine/src/manager.rs:951-955` (`try_wait`), `1044-1054`, `1073-1088`, `1122-1124`, `1220-1249`, `1645-1658` (`finish_process_termination`)
  - `crates/speedia-engine/src/probe.rs:324-326`, `336-338`, `348-354`, `366`
  - `crates/speedia-engine/src/bench.rs:561-563`, `569-571`, `576-582`, `592`
- **Referencia previa:** `H-08` (introdujo `ProcessJobGuard::spawn_attached` en Windows; la contención Unix con `setpgid`/`kill(-pgid)` se incorporó en la Etapa 8).
- **Qué ocurre y evidencia:**
  En sistemas POSIX (Linux y macOS), el PID de un proceso hijo (y por tanto el PGID creado mediante `setpgid(0, 0)`) permanece reservado por el kernel **solo mientras el hijo no haya sido cosechado** con `waitpid` (`Child::wait` o `Child::try_wait` devolviendo `Some`). Una vez cosechado el hijo (y si no quedan otros miembros en el grupo), el kernel devuelve el PID/PGID inmediatamente al conjunto reutilizable.

  Sin embargo, **todos** los llamadores del workspace cosechan primero al hijo y solo después sueltan `job_guard`, disparando `Drop -> terminate_process_group(pgid)` (`libc::kill(-pgid, SIGTERM)` seguido a los 200 ms de `libc::kill(-pgid, SIGKILL)`):

  ```rust
  // crates/speedia-engine/src/manager.rs:1645-1658
  fn finish_process_termination(
      (child, job_guard, pipe_readers): (
          Option<Child>,
          Option<ProcessJobGuard>,
          Option<PipeReaderHandles>,
      ),
  ) {
      if let Some(mut child) = child {
          let _ = child.kill();
          let _ = child.wait(); // <-- cosecha el PID: el kernel ya puede reciclar `pgid`
      }
      drop(job_guard);          // <-- envía SIGTERM y SIGKILL a `-pgid` tras el reap
  ```

  El mismo orden invertido ocurre en:
  - `manager.rs:954` (`c.try_wait()` cosecha al hijo) → hasta **500 ms** de espera en `readers.join_with_timeout` (`1009`) → e incluso un reintento completo de `mlock` con spawn + `update_engine_process` antes de sobreescribir `guard.job_guard = Some(new_job)` (`1087`) o `guard.job_guard = None` (`1123`).
  - `manager.rs:1044-1054`, `1073-1082`, `1220-1243` (`new_child.kill(); new_child.wait(); drop(new_job);`).
  - `probe.rs:324-326`, `336-338`, `348-354`, `366` (tanto al completar `try_wait` como al cancelar o agotar timeout).
  - `bench.rs:561-563`, `569-571`, `576-582`, `592` (en cada ensayo exitoso, cancelado o con timeout de `llama-bench`).

  Además, concurren tres defectos adicionales en `job_object.rs`:
  1. **Sin parada temprana ante `EPERM` en `terminate_process_group` (`job_object.rs:198-219`):** solo verifica `err == libc::ESRCH`. Si otro usuario recicla el PGID, `kill(-pgid, SIGTERM)` falla con `EPERM`, pero el bucle duerme los 200 ms íntegros sondeando `kill(-pgid, 0)` (que también devuelve `EPERM`) y luego intenta igualmente `kill(-pgid, SIGKILL)`.
  2. **`ProcessJobGuard::attach` inseguro en Unix (`job_object.rs:48-58`):** exportado públicamente en `speedia_engine::ProcessJobGuard`, construye `Self { pgid: i32::try_from(child.id()).ok().filter(|&p| p > 1) }` **sin verificar** `libc::getpgid(pid) == pid`. Si se invoca sobre un proceso no creado con `setpgid(0, 0)`, `Drop` enviará `SIGTERM`/`SIGKILL` a cualquier grupo cuyo PGID coincida con `child.id()` (o fallará en contener al proceso).
  3. **Fallo permanente en `OnceLock` del hilo spawner de Linux (`job_object.rs:144-160`):** `spawn_via_process_lifetime_thread` descarta el `Result` de `std::thread::Builder::new().spawn(...)` con `let _ = ...`. Si la creación del hilo falla momentáneamente (p. ej. `EAGAIN`/límite de hilos), `rx` se destruye de inmediato pero `SPAWNER` memoriza para siempre el `Sender` desconectado, impidiendo volver a lanzar ningún motor o sondeo durante toda la vida del proceso.
  4. **Apagado abrupto antes del `SIGTERM`:** en `finish_process_termination` (`manager.rs:1653`), `child.kill()` envía `SIGKILL` al líder antes de que `terminate_process_group` envíe `SIGTERM`, impidiendo un cierre limpio de `llama-server`/`ollama serve` en Unix.

- **Cómo explotarlo o en qué condiciones falla:**
  En un sistema Linux o macOS con carga de procesos (o `pid_max` bajo, p. ej. 32 768 en contenedores/macOS):
  1. `llama-server` o `ollama serve` (PID = PGID = `P`) sale inesperadamente y `supervisor_loop` lo cosecha en `manager.rs:954`, o un sondeo/benchmark termina en `probe.rs:348`/`bench.rs:576`.
  2. Durante la ventana previa a `drop(job_guard)` (hasta 500 ms en `supervisor_loop`), otro proceso del mismo usuario (una shell, sesión tmux, worker de IDE, servidor de desarrollo o servicio de escritorio que llama a `setsid()`/`setpgid(0, 0)`) recibe el PID `P` y crea el grupo de procesos `P`.
  3. `drop(job_guard)` ejecuta `libc::kill(-P, SIGTERM)` y a los 200 ms `libc::kill(-P, SIGKILL)`, **matando por la fuerza un grupo de procesos completamente ajeno que SpeedIA nunca lanzó** (violación directa de la Invariante 23).

- **Recomendación concreta:**
  - En todos los puntos de terminación explícita (`finish_process_termination`, timeout/cancelación de `probe.rs` y `bench.rs`), soltar `job_guard` (o invocar un método explícito `terminate_and_disarm()`) **antes** de llamar a `child.wait()` (y en Unix evitar `child.kill()` previo para permitir que `SIGTERM` actúe sobre el grupo antes de `SIGKILL`).
  - Para detectar la salida espontánea del hijo en `supervisor_loop`, `probe.rs` y `bench.rs` sin liberar el PID antes de limpiar el grupo: usar en Unix `waitid(P_PID, pid, &mut siginfo, WEXITED | WNOHANG | WNOWAIT)` para detectar que el hijo murió manteniéndolo como zombi (lo que **garantiza a nivel de kernel** que el PID/PGID `P` no puede reciclarse), ejecutar entonces `terminate_process_group(pgid)` + desarmar el guard, y solo **después** cosechar al hijo con `child.wait()`/`try_wait()`.
  - En `terminate_process_group`, retornar inmediatamente tanto ante `ESRCH` como ante `EPERM`.
  - Restringir o eliminar `ProcessJobGuard::attach` en Unix (o validar `libc::getpgid(pid) == pid`), y gestionar de forma recuperable la creación del hilo `speedia-linux-pdeathsig-spawner` en lugar de almacenar un `Sender` muerto en `OnceLock`.

---

### [H5-02] Sin contención ante caída abrupta (`SIGKILL`/crash) en macOS y contención incompleta de nietos (como `ollama runner`) en Linux

- **Severidad:** Alta
- **Archivo y línea:**
  - `crates/speedia-engine/src/job_object.rs:88-134` (`spawn_in_process_group`), `136-191` (`spawn_via_process_lifetime_thread`)
  - `crates/speedia-platform/src/linux.rs:691-754` (`run_command_with_timeout`)
  - `crates/speedia-platform/src/macos.rs:526-590` (`run_command_with_timeout`)
- **Qué ocurre y evidencia:**
  La Invariante 3 exige: *"si SpeedIA se cierra o falla, el motor termina también (Job Object en Windows; grupo de procesos con `PDEATHSIG` en Unix)"*.
  1. **macOS carece de `PDEATHSIG` y no tiene mecanismo sustituto (`job_object.rs:91-129`):**
     ```rust
     #[cfg(target_os = "linux")]
     {
         if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM as libc::c_ulong, 0, 0, 0) != 0 { ... }
         if libc::getppid() != parent_pid { libc::_exit(1); }
     }
     ```
     En macOS (`#[cfg(not(target_os = "linux"))]`), `spawn_in_process_group` únicamente ejecuta `setpgid(0, 0)` y la limpieza depende exclusivamente de `impl Drop for ProcessJobGuard`. Si SpeedIA falla de forma abrupta (`SIGKILL`, `SIGSEGV`, `SIGABRT`, cierre forzado desde Monitor de Actividad, `std::process::exit(1)`), los destructores de Rust no se ejecutan y **el motor (`llama-server`, `ollama serve` o `llama-bench`) permanece vivo como huérfano** consumiendo memoria unificada y reteniendo el puerto loopback.
  2. **En Linux, `PR_SET_PDEATHSIG` no alcanza a nietos ni escala a `SIGKILL` tras un crash:**
     Según `prctl(2)`, `PR_SET_PDEATHSIG` se limpia al hacer `fork()`, por lo que solo se entrega `SIGTERM` al hijo directo (`ollama serve`), no a sus subprocesos nietos (`ollama runner` o workers de GPU). Si SpeedIA recibe `SIGKILL` y `ollama serve` está bloqueado en un driver o muere antes de limpiar a sus runners, los nietos pueden sobrevivir huérfanos.
  3. **Comandos auxiliares en `linux.rs` y `macos.rs` sin grupo de procesos ni `join` acotado (`linux.rs:691-754`, `macos.rs:526-590`):**
     `run_command_with_timeout` lanza `powerprofilesctl`, `pmset`, `system_profiler`, `sysctl` y `/bin/ps` sin `setpgid(0, 0)` ni `PDEATHSIG`. Ante timeout, `child.kill()` solo mata al proceso directo; si un subproceso hijo heredó `stdout`/`stderr`, `stdout_handle.join()` / `stderr_handle.join()` (`linux.rs:731-732`, `macos.rs:567-568`) bloquea indefinidamente el hilo llamador.

- **Cómo explotarlo o en qué condiciones falla:**
  - En macOS: iniciar `llama-server` u `ollama serve` con un modelo de 12 GiB y matar el proceso `speedia` con `kill -9 <pid>` (o forzar salida desde el Dock/Activity Monitor). El motor sigue corriendo indefinidamente en segundo plano ocupando el puerto y la RAM; al reabrir SpeedIA, el puerto sigue ocupado y el arranque falla.
  - En Linux/macOS: si `system_profiler` o un wrapper de `powerprofilesctl` genera un hijo que mantiene abierto el descriptor de `stdout` cuando salta el timeout de 5 s, `stdout_handle.join()` congela el hilo de detección de hardware o de `SystemGuard`.

- **Recomendación concreta:**
  - En macOS (y como cobertura de nietos en Linux), evaluar un proceso watchdog mínimo o descriptor de pipe heredado (p. ej. un pequeño binario auxiliar o hilo/subproceso ligero con `kqueue` `EVFILT_PROC`/`NOTE_EXIT` en macOS que vigile el PID padre y ejecute `kill(-pgid, SIGTERM/SIGKILL)` al desaparecer el padre); mientras no exista ese mecanismo en macOS, declarar explícitamente la limitación en `CONTEXTO_AUDITORIA_SpeedIA.md` y documentación de usuario para no prometer garantía de cero huérfanos ante `SIGKILL` en macOS.
  - En `linux.rs::run_command_with_timeout` y `macos.rs::run_command_with_timeout`, usar `setpgid(0, 0)` en `pre_exec` (y `PR_SET_PDEATHSIG` en Linux), matar el grupo antes de `wait()` ante timeout, y acotar el `join` de los hilos lectores de pipes (como `PipeReaderHandles::join_with_timeout` de `H-14`).

---

### [H5-03] Ollama hereda variables `OLLAMA_*` del entorno del usuario sin sanear (incl. `OLLAMA_ORIGINS=*`) y omite `EngineConfig::validate_parameters()` en todos los puntos de entrada

- **Severidad:** Alta
- **Archivo y línea:**
  - `crates/speedia-engine/src/manager.rs:526-641` (`start_ollama_locked`), `1595-1615` (`spawn_process_with_env`)
  - `crates/speedia-engine/src/ollama.rs:203-387` (`build_ollama_env`)
  - `src-tauri/src/lib.rs:1268-1290` (`preview_ollama_command_for_state`), `1913-1972` (`start_ollama_engine_blocking`)
  - `crates/speedia-cli/src/main.rs:1886-1900` (`handle_run_ollama_command`)
- **Referencia previa:** `H-01` (introdujo `EngineConfig::validate_parameters()` con cotas estrictas del catálogo para `llama.cpp`, pero las rutas nuevas de Ollama de Etapa 8 no la invocan).
- **Qué ocurre y evidencia:**
  1. **Herencia sin limpiar de variables `OLLAMA_*` del entorno (`manager.rs:1595-1607`):**
     ```rust
     let mut cmd = Command::new(binary_path);
     cmd.args(args)
         .stdin(Stdio::null())
         .stdout(Stdio::piped())
         .stderr(Stdio::piped());
     for (k, v) in env_vars {
         cmd.env(k, v);
     }
     ```
     `Command::new` hereda íntegramente el entorno del proceso padre y solo sobreescribe las 4–8 claves presentes en `env_vars`. Cualquier otra variable `OLLAMA_*` definida globalmente en el perfil del usuario (muy habitual en usuarios previos de Ollama) se hereda silenciosamente:
     - **`OLLAMA_ORIGINS=*` (seguridad):** si el usuario configuró `OLLAMA_ORIGINS=*` para una extensión de navegador u otra herramienta, el `ollama serve` lanzado por SpeedIA lo hereda y acepta peticiones cross-origin (`fetch`/`POST`) desde **cualquier sitio web abierto en el navegador** hacia `http://127.0.0.1:<puerto>`, permitiendo inferencia no autorizada, descarga/borrado de modelos o DoS de VRAM/RAM.
     - **Deriva silenciosa frente al comando previsualizado:** cuando `ctx_size`, `flash_attn`, `cache_type_k/v` o `idle_timeout_secs` son `None`/`Auto`, `build_ollama_env` no emite `OLLAMA_CONTEXT_LENGTH`, `OLLAMA_FLASH_ATTENTION`, `OLLAMA_KV_CACHE_TYPE` ni `OLLAMA_KEEP_ALIVE`. Si esas variables existen en el entorno del usuario (o `OLLAMA_SCHED_SPREAD`, `OLLAMA_LLM_LIBRARY`, `OLLAMA_LOAD_TIMEOUT`, `OLLAMA_DEBUG`), Ollama las aplica en secreto contradiciendo la previsualización transparente.
     - **`OLLAMA_MODELS` no validado al spawnear:** aunque `default_ollama_models_dir()` (`ollama.rs:572-576`) valida `OLLAMA_MODELS` con `validate_local_path`, `spawn_process_with_env` pasa cualquier `OLLAMA_MODELS` (incluso una ruta UNC `\\servidor\recurso` en Windows) directamente al subproceso `ollama serve`.
  2. **Bypass de `EngineConfig::validate_parameters()` en Ollama (`ollama.rs:203-224`, `src-tauri/src/lib.rs:1913-1940`, `manager.rs:526-545`, `cli/src/main.rs:1886`):**
     A diferencia de `llama.cpp` (`manager.rs:413`, `src-tauri/src/lib.rs:2005`), **ninguna** ruta de Ollama invoca `config.validate_parameters()`. `build_ollama_env` únicamente comprueba `host == "127.0.0.1"`, `port != 0`, `ctx_size != Some(0)` e `idle_timeout_secs != Some(0)`. En consecuencia, se aceptan y propagan:
     - `ctx_size = Some(1)` o `Some(u32::MAX)` (saltándose el rango `128..=1048576` de `param_catalog.json`), generando `OLLAMA_CONTEXT_LENGTH=4294967295` y `options.num_ctx: 4294967295`.
     - `threads = Some(0)` o `Some(u32::MAX)`, `batch_size = Some(0)` o `Some(u32::MAX)`, `gpu_layers = Some(u32::MAX)` enviados directamente en `POST /api/generate` (`OllamaModelOptions`).
     - `config.schema` inválido, `override_tensors` arbitrarios o caracteres de control/BiDi en `config.model_path`.

- **Cómo explotarlo o en qué condiciones falla:**
  - **Escenario 1 (CORS abierto en Ollama gestionado):** Un usuario tiene `OLLAMA_ORIGINS=*` en sus variables de entorno de usuario (Windows/Linux/macOS) y lanza Ollama desde SpeedIA asumiendo aislamiento local; cualquier página maliciosa en su navegador puede enviar `POST http://127.0.0.1:11434/api/generate` o `/api/pull` sin restricción CORS.
  - **Escenario 2 (parámetros fuera de rango vía IPC o CLI):** Invocar `start_ollama_engine` (o `speedia-cli run --engine ollama --ctx 1 --threads 0 --batch 0`) pasa `OLLAMA_CONTEXT_LENGTH=1` y `{"options":{"num_ctx":1,"num_thread":0,"num_batch":0}}` sin que SpeedIA lo rechace.

- **Recomendación concreta:**
  - En `start_ollama_locked` / `spawn_process_with_env` (cuando el motor es Ollama), eliminar todas las variables heredadas cuyo nombre empiece por `OLLAMA_` (`for (k, _) in std::env::vars_os() { if k.to_string_lossy().to_ascii_uppercase().starts_with("OLLAMA_") { cmd.env_remove(k); } }`), preservando únicamente `OLLAMA_MODELS` si pasa `validate_local_path` (y mostrándolo o documentándolo), y aplicar después solo las `env_vars` verificadas de `build_ollama_env` (sin `OLLAMA_ORIGINS=*`).
  - Invocar `config.validate_parameters()` al inicio de `build_ollama_env` (en `ollama.rs:203`) para cubrir simultáneamente Tauri IPC, `EngineManager`, `OllamaEngine` y `speedia-cli`.

---

### [H5-04] Cliente HTTP del supervisor sin `Policy::none()` ni acotado de cuerpo, riesgo de precarga en un Ollama ajeno en auto-restart, falso `Running` ante fallo de precarga y `/api/tags`/`/api/ps` sin validar

- **Severidad:** Media
- **Archivo y línea:**
  - `crates/speedia-engine/src/manager.rs:922` (`http_client`), `1203-1255` (auto-restart), `1322-1380` (health + preload), `1805-1890` (`check_llama_health`, `poll_llama_slots`)
  - `crates/speedia-engine/src/ollama.rs:491-568` (`parse_ollama_tags_json`, `parse_ollama_ps_json`), `812-838`, `885-935` (`preload_ollama_model`)
- **Referencia previa:** `H-11` (añadió `ensure_loopback_port_available` en el arranque inicial, pero no en auto-restart ni en el cliente HTTP del supervisor).
- **Qué ocurre y evidencia:**
  1. **Redirecciones HTTP permitidas en `supervisor_loop` (`manager.rs:922, 1806, 1857`):**
     ```rust
     // crates/speedia-engine/src/manager.rs:922
     let http_client = Client::builder().no_proxy().build().ok();
     ```
     A diferencia de `build_loopback_ollama_client` (`ollama.rs:776-783`) y `build_loopback_metrics_client` (`telemetry.rs:285`), el cliente compartido del supervisor (usado por `check_ollama_health_with_client`, `check_llama_health_with_client` y `poll_llama_slots_with_client`) y los helpers públicos `check_llama_health`/`poll_llama_slots` **no configuran `.redirect(reqwest::redirect::Policy::none())`**. Además, `check_llama_health_with_client` (`manager.rs:1831`, `resp.text()`) y `poll_llama_slots_with_client` (`1879`, `resp.json()`) leen cuerpos HTTP sin límite de bytes.
  2. **Auto-restart sin comprobación de puerto y posible precarga en un Ollama ajeno (`manager.rs:1203-1255`, `1322-1378`):**
     Al hacer auto-restart (`auto_restart.enabled = true`), `supervisor_loop` relanza `ollama serve` sin volver a llamar a `ensure_loopback_port_available`. Si durante el backoff un demonio externo (p. ej. el servicio `ollama` del sistema o Ollama Desktop) ocupa `127.0.0.1:11434`, el hijo de SpeedIA falla al enlazar, pero antes de que el siguiente ciclo detecte su salida, `check_ollama_health_with_client` obtiene `200 OK` de la instancia **ajena** y ejecuta `preload_ollama_model` (`manager.rs:1360`), cargando un modelo en un servidor Ollama que SpeedIA no lanzó ni controla. Lo mismo puede ocurrir si otro proceso captura el puerto en la ventana TOCTOU entre `ensure_loopback_port_available` (`563`) y el `bind` de `ollama serve`, o al ejecutar `unload_ollama_model` en `stop_locked` (`663`) sin verificar antes que nuestro `child` siga vivo.
  3. **Falso estado `Running` cuando `preload_ollama_model` falla (`manager.rs:1371-1390`) y error sin truncar (`ollama.rs:927-932`):**
     Si `preload_ollama_model` devuelve `Err` (modelo inexistente HTTP 404, OOM HTTP 500, timeout), `supervisor_loop` registra únicamente una línea de log (`Ollama model preload warning`) y aun así transiciona a `EngineStatus::Running` conservando `active_model = Some(model)`. Además, `preload_ollama_model` incrusta hasta **2 MiB** crudos del cuerpo de error en `EngineError::Runtime` sin truncar ni sanear caracteres de control.
  4. **`/api/tags` y `/api/ps` sin validación de nombres ni cotas de campos (`ollama.rs:491-568`):**
     `parse_ollama_tags_json` y `parse_ollama_ps_json` aceptan cualquier `name` no vacío sin pasar por `validate_ollama_model_name` (a diferencia del escáner offline en `600`) y sin acotar el número de modelos ni la longitud de `name`, `parameter_size`, `quantization_level`, `family` y `modified_at`. Como `get_ollama_status` / `list_engines` consulta cualquier servicio escuchando en `127.0.0.1:<port>`, un proceso local malicioso o ajeno en `11434` puede inyectar nombres inválidos (p. ej. `-flag`, `../escape` o cadenas masivas) en el selector de modelos de la UI.

- **Cómo explotarlo o en qué condiciones falla:**
  - Un proceso local en el puerto objetivo devuelve `302 Found` hacia `http://externo.ejemplo/ping`: `supervisor_loop` sigue la redirección hacia internet (violando Invariante 5). Si devuelve `503` con un cuerpo de varios cientos de MiB, `resp.text()` en `manager.rs:1831` consume RAM sin límite.
  - Con `auto_restart` habilitado y `ollama.service` arrancando en `11434`, SpeedIA precarga el modelo en el servicio ajeno.
  - Si el usuario escribe un tag inexistente (`modelo-que-no-existe:latest`) y lanza Ollama, la UI muestra estado verde *Activo* con ese modelo como activo pese a que `/api/generate` devolvió HTTP 404.

- **Recomendación concreta:**
  - Añadir `.redirect(reqwest::redirect::Policy::none())` a todos los `Client::builder()` de `manager.rs` y reutilizar lectura acotada (`read_bounded_http_body`) en `/health` y `/slots`.
  - Llamar a `ensure_loopback_port_available` antes de respawnear en auto-restart, y verificar `child.try_wait() == Ok(None)` inmediatamente antes de `preload_ollama_model` y `unload_ollama_model`.
  - Ante error de `preload_ollama_model`, reflejar un aviso visible en `last_note` / `safety_warnings` (o estado `Unhealthy`) y limpiar `active_ollama_model`; truncar `body` de error a p. ej. 512 bytes.
  - Validar `name` con `validate_ollama_model_name` y acotar conteos/longitudes en `parse_ollama_tags_json` y `parse_ollama_ps_json`.

---

### [H5-05] `discover_ollama_binary(Some(custom_path))` hace fallback silencioso a `PATH` si la ruta explícita es inválida o no existe

- **Severidad:** Media
- **Archivo y línea:**
  - `crates/speedia-engine/src/ollama.rs:84-121` (`resolve_ollama_binary`, `discover_ollama_binary`), `985-991` (`OllamaEngine::resolve_binary`)
  - `src-tauri/src/lib.rs:1199`, `1436`, `1926`
  - `crates/speedia-cli/src/main.rs:1700-1706`, `1770-1782`
- **Referencia previa:** `H2-02` / `H-02` (establecieron comportamiento *fail-closed* para rutas explícitas en `resolve_active_server_binary` y `discover_llama_binary_for_paths`).
- **Qué ocurre y evidencia:**
  En `crates/speedia-engine/src/ollama.rs:102-121`:
  ```rust
  pub fn discover_ollama_binary(custom_path: Option<&Path>) -> Option<PathBuf> {
      if let Some(custom) = custom_path
          && let Some(resolved) = resolve_ollama_binary(custom)
      {
          return Some(resolved);
      }

      let exe_name = ollama_exe_name();
      if let Some(path_var) = std::env::var_os("PATH") { ... }
      standard_ollama_candidates()...
  }
  ```
  Cuando el llamador proporciona una ruta explícita `Some(custom)` — ya sea vía `speedia-cli run --engine ollama --engine-bin <ruta>`, `speedia-cli engine probe --engine ollama --engine-bin <ruta>`, `OllamaEngine::new(paths, Some(ruta))` o la preferencia guardada `settings.ollama_binary_path` tras moverse/borrarse el binario —, si `resolve_ollama_binary(custom)` devuelve `None`, la función **no falla**: continúa buscando en `PATH` (por delante de las ubicaciones estándar del SO) y ejecuta en silencio otro binario distinto al elegido.

  Adicionalmente, `resolve_ollama_binary` (`ollama.rs:84-99`) usa `path.is_file()` y `matches_exe_name(path, exe_name)` **sin comprobar el destino de enlaces simbólicos**: un enlace simbólico llamado `ollama` (o `ollama.exe`) que apunte a un binario arbitrario distinto (p. ej. `/bin/sh` o `calc.exe`, o incluso una ruta UNC vía symlink en Windows) supera la comprobación de nombre y se ejecuta con `--version` o `serve` (si bien los symlinks legítimos como Homebrew `/opt/homebrew/bin/ollama -> ../Cellar/ollama/.../bin/ollama` sí apuntan a un ejecutable llamado `ollama`).

- **Cómo explotarlo o en qué condiciones falla:**
  - `speedia-cli run --engine ollama --engine-bin /ruta/inexistente/ollama` o `--engine-bin /tmp/otro_binario`: en vez de devolver error, SpeedIA ejecuta silenciosamente `/usr/bin/ollama` (o cualquier `ollama` colocado en un directorio temprano de `PATH`).
  - En Tauri, si el usuario eligió una instalación específica de Ollama mediante `pick_ollama_binary` y posteriormente la movió o desinstaló, `start_ollama_engine` ejecuta en silencio otro `ollama` del `PATH` sin avisar.
  - En un directorio escribible en `PATH` (o seleccionado con `pick_ollama_binary`), un symlink llamado `ollama` apuntando a otro ejecutable elude la comprobación `matches_exe_name`.

- **Recomendación concreta:**
  - Cuando `explicit` sea `Some(path)`, fallar explícitamente (`Err(EngineError::NotFound)` / `None`) en lugar de caer silenciosamente a `PATH`; en la configuración persistida de Tauri, avisar si `settings.ollama_binary_path` ya no existe antes de ofrecer autodetección.
  - En `resolve_ollama_binary` y en el escaneo de `PATH`, canonicalizar con `fs::canonicalize` y verificar `validate_local_path(&canonical)` (impidiendo escapes vía symlink a rutas UNC) y `matches_exe_name(&canonical, exe_name)` (compatible con Homebrew/Linux donde el destino canónico también se llama `ollama`).

---

### [H5-06] Escáner offline de manifiestos de Ollama (`discover_local_ollama_models`): contador `visited` solo en el 4.º nivel, comprobación *fail-open* de symlinks y `USERPROFILE` priorizado sobre `HOME` en Unix

- **Severidad:** Media
- **Archivo y línea:**
  - `crates/speedia-engine/src/ollama.rs:571-581` (`default_ollama_models_dir`), `607-714` (`discover_local_ollama_models`), `716-737` (`parse_manifest_total_size`), `740-753` (`probe_ollama_binary`)
  - `src-tauri/src/lib.rs:1199-1211` (`build_ollama_discovery_info`)
  - `crates/speedia-cli/src/main.rs:1708-1725` (`handle_ollama_probe_command`)
- **Qué ocurre y evidencia:**
  1. **Límite `MAX_LOCAL_MANIFEST_SCAN` burlado en niveles 1–3 (`ollama.rs:638-685`):**
     `visited += 1` (`línea 683`) se incrementa únicamente dentro del cuarto bucle (`tag_files`). Si `<models_dir>/manifests` contiene decenas de miles de directorios vacíos (o sin archivos de tag) en los niveles `registries`, `namespaces` o `model_dirs`, `visited` permanece en `0` y el escáner recorre un número **ilimitado** de directorios.
  2. **Comprobación *fail-open* de enlaces simbólicos (`ollama.rs:641-689`):**
     ```rust
     // ollama.rs:641-645
     let Ok(reg_meta) = reg_entry.metadata() else { continue; };
     if reg_entry.file_type().is_ok_and(|ft| ft.is_symlink()) || !reg_meta.is_dir() { continue; }
     // ollama.rs:655-659 (y repetido en 669-673, 684-688)
     if ns_entry.file_type().is_ok_and(|ft| ft.is_symlink() || !ft.is_dir()) { continue; }
     ```
     Si `file_type()` devuelve `Err(_)`, `is_ok_and(...)` devuelve **`false`**, por lo que **no** se hace `continue` y el escáner continúa abriendo el directorio/archivo (y en el nivel 1 `reg_entry.metadata()` sigue symlinks). Además, `default_ollama_models_dir()` (`571-581`) y `discover_local_ollama_models` (`621-624`) solo comprueban `symlink_metadata` en `manifests_root`, no en `base_dir` (`OLLAMA_MODELS` o `~/.ollama/models`), y `parse_manifest_total_size` (`717`) abre el archivo directamente con `File::open` (sin `symlink_metadata` ni `O_NOFOLLOW` en Unix, vulnerable a TOCTOU contra un FIFO bloqueante).
  3. **`USERPROFILE` evaluado antes que `HOME` en Linux y macOS (`ollama.rs:578`):**
     `std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))` no usa `#[cfg(target_os = "windows")]`. En entornos Linux/macOS donde `USERPROFILE` esté exportada (p. ej. WSL, contenedores o sesiones híbridas), resuelve una ruta incorrecta en lugar de `$HOME/.ollama/models`.
  4. **Doble escaneo de manifiestos y sondeo `ollama --version` sin caché (`src-tauri/src/lib.rs:1199-1211`, `cli/src/main.rs:1708-1725`):**
     `probe_ollama_binary` (`ollama.rs:747`) ejecuta `discover_local_ollama_models(None)`, pero `build_ollama_discovery_info` descarta `p.models` (`.and_then(|p| p.version)`) y vuelve a invocar `discover_local_ollama_models(None)` inmediatamente después. Además, cada llamada a `list_engines`, `select_engine`, `set_engine_kind` o `get_ollama_status` vuelve a spawnear el subproceso `ollama --version` sin caché por `(ruta, tamaño, mtime)`.

- **Cómo explotarlo o en qué condiciones falla:**
  - Un directorio `OLLAMA_MODELS/manifests` con 100 000 subdirectorios vacíos provoca un escaneo sin cota que bloquea `get_ollama_status`/`list_engines` indefinidamente.
  - En WSL o una sesión Unix con `USERPROFILE=C:\Users\alice` en el entorno, `discover_local_ollama_models` intenta leer `C:\Users\alice/.ollama/models` en lugar de `/home/alice/.ollama/models` y no descubre ningún modelo local.

- **Recomendación concreta:**
  - Incrementar `visited += 1` en **todos** los niveles del árbol (acotado por un presupuesto total, p. ej. `MAX_LOCAL_MANIFEST_ENTRIES = 2048`, además de `MAX_LOCAL_MANIFEST_SCAN = 512` manifiestos).
  - Hacer *fail-closed* todas las comprobaciones de `file_type()`: `let Ok(ft) = entry.file_type() else { continue; }; if ft.is_symlink() || !ft.is_dir() { continue; }`; verificar también que `base_dir` no sea symlink y abrir manifiestos con `O_NOFOLLOW` en Unix (o verificando `symlink_metadata` + `is_file()`).
  - Usar `#[cfg(target_os = "windows")]` para `USERPROFILE` y `#[cfg(not(target_os = "windows"))]` para `HOME`.
  - Reutilizar `probed.models` (o separar `probe_ollama_version`) y cachear la versión de `ollama` en `AppEngineState` por `(path, len, modified)`.

---

### [H5-07] `setpriority` con `nice -5` / `-10` falla sistemáticamente con `EACCES` sin `root`/`CAP_SYS_NICE` en Linux y macOS en la configuración por defecto

- **Severidad:** Media
- **Archivo y línea:**
  - `crates/speedia-platform/src/linux.rs:197-203` (`priority_to_unix_nice`), `871-889` (`apply_process_priority`)
  - `crates/speedia-platform/src/macos.rs:615-633` (`apply_process_priority`)
  - `crates/speedia-engine/src/discovery.rs:101` (`default_process_priority() -> AboveNormal`)
  - `crates/speedia-core/src/restore.rs:365-367` (`SystemTuningOptions::default`)
  - `crates/speedia-platform/src/safety.rs:677-749`
- **Qué ocurre y evidencia:**
  SpeedIA está diseñado explícitamente para ejecutarse **sin permisos de administrador ni `sudo`** en los tres sistemas operativos. Sin embargo, la prioridad por defecto es `ProcessPriority::AboveNormal` (`discovery.rs:101`, `restore.rs:365`), que en Linux y macOS se traduce a valores negativos de `nice`:
  ```rust
  // crates/speedia-platform/src/linux.rs:197-203
  pub fn priority_to_unix_nice(priority: ProcessPriority) -> i32 {
      match priority {
          ProcessPriority::Normal => 0,
          ProcessPriority::AboveNormal => -5,
          ProcessPriority::High => -10,
      }
  }
  ```
  En POSIX (Linux `setpriority(2)` con `RLIMIT_NICE = 0` por defecto en cuentas de escritorio y macOS para todo usuario no-`root`), un proceso sin privilegios (`CAP_SYS_NICE` / `RLIMIT_NICE >= 25..30` en Linux, o `root` en macOS) **no puede disminuir el valor `nice` por debajo de `0`**: `libc::setpriority(PRIO_PROCESS, pid, -5)` devuelve `-1` con `errno = EACCES` (`Permission denied`).

  En consecuencia, en **cada** lanzamiento del motor en instalaciones estándar de Linux y macOS, `SystemGuard::apply_for_engine`:
  1. Escribe una entrada `ProcessPriority` en `restore.json`,
  2. Ejecuta `setpriority(pid, -5)` que falla con `EACCES`,
  3. Deshace la escritura de `restore.json` (dos escrituras atómicas innecesarias por arranque), y
  4. Emite una advertencia permanente `SafetyWarningCode::ProcessPriorityFailed` (*"Could not set process priority: setpriority(PID ..., nice -5) failed: Permission denied (os error 13)"*).

  Además, `SystemSafetyPanel.tsx:180-200` permite elegir `Above Normal` y `High` sin advertir que elevar la prioridad en Linux/macOS requiere privilegios del sistema.

- **Cómo explotarlo o en qué condiciones falla:**
  Reproducible en cualquier cuenta estándar de escritorio Linux (donde `ulimit -e` es `0`) o macOS simplemente lanzando `llama-server` u `ollama serve` con los ajustes por defecto de SpeedIA: el usuario recibe un aviso de error de permisos en cada inicio.

- **Recomendación concreta:**
  - En `linux.rs` y `macos.rs`, si `setpriority` falla con `EACCES` o `EPERM` al intentar un `nice < 0`, devolver `PlatformError::Unsupported` (o comprobar en Linux `getrlimit(RLIMIT_NICE)` para saber de antemano si `nice -5/-10` está permitido sin privilegios).
  - En macOS (y en Linux cuando `RLIMIT_NICE < 25`), fijar el valor por defecto o efectivo a `ProcessPriority::Normal` (o mostrar en `SystemSafetyPanel` que elevar prioridad en Unix requiere `RLIMIT_NICE`/`CAP_SYS_NICE` y se omite sin privilegios).

---

### [H5-08] `LinuxPlatform`: `select_high_performance_from_plans` ignora el estado `Degraded` de `powerprofilesctl`, faltan `LC_ALL=C` y textos multiplataforma en `safety.rs`/UI

- **Severidad:** Media
- **Archivo y línea:**
  - `crates/speedia-platform/src/linux.rs:85-156`, `538-540` (`select_high_performance_from_plans`), `763-814` (`run_powerprofilesctl`), `855-860` (`query_high_performance_plan_id`)
  - `crates/speedia-platform/src/safety.rs:459`, `577`, `591`, `647`, `932`, `1149`, `1319-1326`
  - `ui/src/i18n/locales/en.json:367, 371, 377`, `ui/src/i18n/locales/es.json:367, 371, 377`
- **Qué ocurre y evidencia:**
  1. **Desacople con el estado `Degraded` entre `snapshot()` y `apply_for_engine()` (`linux.rs:538-540` vs `855-860`):**
     - En `apply_for_engine()`, `LinuxPlatform::high_performance_plan_id()` (`linux.rs:855-860`) parsea `Degraded:` con `parse_powerprofilesctl_list_detailed` y llama a `select_non_degraded_linux_performance_id(&detailed)`, devolviendo **`None`** cuando `performance` está degradado (p. ej. `Degraded: yes (lap-detected)` o `high-operating-temperature`).
     - Sin embargo, en `SystemGuard::snapshot()` (`safety.rs:1322-1325`), se llama a `list_power_plans()` (que descarta el campo `degraded`) y luego a `LinuxPlatform::select_high_performance_from_plans(&available_power_plans)` (`linux.rs:538-540`), que busca únicamente `p.id == "performance"` y devuelve **`Some("performance")` aunque esté degradado**. Así, el panel muestra «Plan de Alto rendimiento: Disponible» mientras que al lanzar el motor se omite con `PowerPlanMissing`.
  2. **Ausencia de `LC_ALL=C` en `run_powerprofilesctl` (`linux.rs:787`) y sensibilidad del parser `Degraded:` (`linux.rs:119-125`):**
     A diferencia de `/bin/ps` en macOS (`macos.rs:682`), `run_powerprofilesctl` no establece `LC_ALL=C`. Además, `value != "no" && value != "false"` marcaría como degradado valores benignos como `"none"` o una traducción localizada si algún wrapper o futura versión de `power-profiles-daemon`/`tuned-ppd` localizara la salida.
  3. **Mensajes codificados para Windows en `safety.rs` e i18n:**
     Incluso cuando `platform_name` es `"linux"` o `"macos"`, `safety.rs` emite:
     - `577`: `"... and run powercfg /setactive ..."` (en Linux ejecuta `powerprofilesctl set`, no `powercfg`).
     - `459` y `591`: `"No High Performance power plan exists on this system (Modern Standby)..."` (término exclusivo de Windows, también en `en.json:367` y `es.json:367`).
     - `647`, `932`, `1149` (y `en.json`/`es.json:371, 377`): `"without modifying Windows"` / `"sin modificar Windows"`.

- **Cómo explotarlo o en qué condiciones falla:**
  En un portátil Linux con `power-profiles-daemon` apoyado en el regazo (`Degraded: yes (lap-detected)`): `SystemSafetyPanel` indica que *Alto rendimiento* está disponible, pero al lanzar el motor SpeedIA muestra la advertencia de que el equipo tiene «Windows Modern Standby» y mantiene `balanced`; en modo `dry-run`, el registro en Linux dice que ejecutaría `powercfg /setactive performance` sin modificar Windows.

- **Recomendación concreta:**
  - Añadir `#[serde(default)] pub degraded: bool` a `PowerPlan` (o filtrar perfiles degradados en `select_high_performance_from_plans`) para que `SystemGuard::snapshot()` y `apply_for_engine()` sean estrictamente coherentes sin duplicar subprocesos.
  - Pasar `LC_ALL=C` al invocar `powerprofilesctl` y aceptar `"none"` además de `"no"`/`"false"` en `parse_powerprofilesctl_list_detailed`.
  - Sustituir las referencias fijas a `Windows`, `Modern Standby` y `powercfg /setactive` en `safety.rs`, `localize.ts`, `en.json` y `es.json` por textos dependientes de `platform.name()` o neutrales respecto al sistema operativo.

---

### [H5-09] Regresión de `H-07` en Unix: `is_process_running` trata `EPERM` como vivo en Linux/macOS y macOS no excluye procesos zombi (`Z`) en `is_process_running` ni en `parse_macos_ps_identity`

- **Severidad:** Media
- **Archivo y línea:**
  - `crates/speedia-platform/src/linux.rs:916-955` (`check_process_running`, `query_process_identity`)
  - `crates/speedia-platform/src/macos.rs:279-301` (`parse_macos_ps_identity`), `659-691` (`check_process_running`, `query_process_identity`)
  - `crates/speedia-platform/src/traits.rs:97-136` (`is_matching_process_running`)
  - Comparativa: `crates/speedia-platform/src/windows.rs:687-745` (`ERROR_ACCESS_DENIED => false`)
- **Referencia previa:** `H-07` (corrigió en Windows que `ERROR_ACCESS_DENIED` devolviera `false` como "no es nuestro proceso"; la implementación Unix de Etapa 8 reintrodujo la semántica contraria).
- **Qué ocurre y evidencia:**
  1. **Semántica invertida ante `EPERM` en Linux y macOS:**
     En Windows (`windows.rs:730-745`), si `OpenProcess` devuelve `ERROR_ACCESS_DENIED` (proceso de `SYSTEM` u otro usuario que recicló el PID), `check_process_running` devuelve `false`. En cambio:
     - En **macOS** (`macos.rs:667-673`): `kill(raw_pid, 0)` con `errno == libc::EPERM` devuelve **`true`**.
     - En **Linux** (`linux.rs:924-936`): `kill(raw_pid, 0)` con `errno == libc::EPERM` **no** devuelve `false`; intenta leer `/proc/<pid>/stat` y, si falla (por ejemplo en sistemas endurecidos montados con `hidepid=2`), cae al **`return true`** final (`línea 936`).
     Cuando un `RestoreEntry` carece de identidad (`(None, None)`, p. ej. por un journal heredado o un fallo/timeout de `/bin/ps` al registrar la entrada en macOS), `is_matching_process_running` (`traits.rs:116`) recurre a `is_process_running(pid)`, produciendo el mismo falso positivo de `H-07` que bloquea indefinidamente la restauración en `recover_on_startup()`.
  2. **Procesos zombi (`Z`) considerados vivos en macOS (`macos.rs:279-301, 659-691`):**
     En macOS, `kill(zombie_pid, 0)` devuelve `0` (`true`) y `/bin/ps -ww -o lstart=,comm= -p <pid>` devuelve la línea del proceso zombi porque no solicita la columna `stat=` ni descarta el estado `Z` (a diferencia de Linux `parse_proc_stat_identity` en `linux.rs:235`). Por tanto, un motor muerto en estado zombi en macOS sigue pasando tanto `is_process_running` como `is_matching_process_running`.
  3. **Fragilidad de `parse_macos_ps_identity` (`macos.rs:279-301`):**
     `lstart` en BSD `ps` depende de la zona horaria (`TZ`, no solo `LC_ALL=C`) y tiene resolución de 1 segundo; además, `rest_comm.join(" ")` colapsa espacios múltiples en rutas de ejecutables que contengan espacios consecutivos.

- **Cómo explotarlo o en qué condiciones falla:**
  - En un equipo Linux con `/proc` montado con `hidepid=2` (o en macOS si `/bin/ps` falló temporalmente al crear la entrada): tras un crash y reinicio, si el PID registrado lo reutiliza un servicio de `root` (`EPERM`), `recover_on_startup()` omite restaurar el perfil de energía (`RecoverySkippedActiveEngine`) hasta que ese servicio del sistema termine.
  - En macOS, si un hijo queda zombi (o aún no cosechado), `is_matching_process_running` devuelve `true` falsamente.

- **Recomendación concreta:**
  - Tratar `EPERM` de `kill(pid, 0)` como `false` ("no pertenece a nuestro usuario, no es nuestro motor") tanto en `linux.rs:927` como en `macos.rs:672`, unificando la semántica con Windows (`H-07`).
  - En macOS, incluir `stat=` en `ps` (`-ww -o stat=,lstart=,comm=`) con `TZ=UTC` y `LC_ALL=C`, descartar cualquier estado que empiece por `Z` y preservar el espaciado exacto del campo `comm` tras el 5.º token (o migrar a `proc_pidinfo(PROC_PIDTBSDINFO)` + `proc_pidpath`, evitando además el subproceso `/bin/ps`).

---

### [H5-10] Detección de hardware Linux/macOS: VRAM `None` para NVIDIA en Linux sysfs, deduplicación por nombre en macOS (análoga a `H3-10`), `system_profiler` sin `LC_ALL=C` ni caché y `PRIMARY_GPU_NAME` cacheando fallos

- **Severidad:** Media
- **Archivo y línea:**
  - `crates/speedia-platform/src/linux.rs:306-352`, `964-994` (`query_system_gpus`)
  - `crates/speedia-platform/src/macos.rs:43-61` (`parse_macos_size_string`), `187-269` (`parse_macos_displays_profiler_json`), `504-505`, `707-754`
- **Referencia previa:** `H3-10` y `V-15` (corrigieron deduplicación por nombre y cacheo permanente de errores WMI en Windows; los nuevos adaptadores Linux/macOS de Etapa 8 repiten defectos equivalentes).
- **Qué ocurre y evidencia:**
  1. **GPU NVIDIA en Linux sin VRAM total en `system_gpus()` (`linux.rs:982`):**
     `query_system_gpus` lee `mem_info_vram_total` en `/sys/class/drm/cardN/device/`, un nodo sysfs específico de `amdgpu` que **no existe** con el driver propietario `nvidia` (ni en Intel `i915`/`xe`). Aunque `linux.rs` ya implementa `LinuxNvmlLibrary` (`1027-1198`), `query_system_gpus()` no consulta NVML. En consecuencia, antes de sondear `llama-server --list-devices` — y **siempre** en modo Ollama o en el asistente de primer uso — una RTX 4090 en Linux aparece como `"NVIDIA GPU [2684] (nvidia)"` con `vram_total_bytes: Unknown`, degradando `recommend_model_size` (`ModelSizeGuidance`), `estimate_fit_by_file_size` y la planificación de memoria.
  2. **Deduplicación por nombre en macOS descarta GPUs idénticas (`macos.rs:212-214`):**
     `if !seen_names.insert(name.to_ascii_lowercase()) { continue; }` elimina una segunda GPU idéntica (p. ej. Mac Pro con dos tarjetas iguales), reproduciendo el mismo problema de `H3-10`.
  3. **`parse_macos_size_string` y `system_profiler` sin `LC_ALL=C` ni caché (`macos.rs:48, 707-743`):**
     - `parts[0].replace(',', "")` elimina las comas asumiendo separador de miles inglés; si un entorno localizado emite coma decimal (p. ej. `"1,5 GB"`), se parsea erróneamente como `15 GiB` (factor ×10). Ni `system_profiler` ni `pmset` se ejecutan con `LC_ALL=C`.
     - `query_system_gpus()` ejecuta `/usr/sbin/system_profiler SPDisplaysDataType -json` (que suele tardar 1–3 s en macOS) más `/usr/sbin/sysctl -n hw.memsize` **sin caché** en cada llamada a `detect_hardware`, `list_engines`, `get_ollama_status`, `list_profiles` y `get_model_size_recommendation`.
  4. **`PRIMARY_GPU_NAME` en macOS memoriza fallos permanentemente (`macos.rs:505, 745-753`):**
     Usa `OnceLock<Option<String>>` con `get_or_init`, por lo que si el primer `system_profiler` falla o vence el timeout de 5 s, `gpu_name` queda en `None` durante toda la sesión (patrón idéntico a `V-15`).

- **Cómo explotarlo o en qué condiciones falla:**
  - En Linux con GPU NVIDIA y modo Ollama (o asistente inicial sin `llama.cpp`): SpeedIA clasifica la GPU como `Dedicated` pero con VRAM desconocida, omitiendo la recomendación de tamaño basada en VRAM dedicada.
  - En macOS, cada cambio de motor o actualización de Ollama bloquea el hilo varios segundos relanzando `system_profiler`, y un fallo transitorio inicial anula permanentemente `gpu_name` en telemetría.

- **Recomendación concreta:**
  - En Linux `query_system_gpus()`, cuando un adaptador DRM tenga `vendor_id == Some(0x10DE)` y `vram_total_bytes.is_none()`, enriquecer nombre y VRAM total mediante `query_nvml_gpu()` si NVML está disponible.
  - En macOS, ejecutar `system_profiler` y `pmset` con `LC_ALL=C`; deduplicar entradas de `SPDisplaysDataType` por bus/slot/índice en vez de solo por nombre; cachear `query_system_gpus()` (solo en `Ok`, con patrón single-flight como `RamDetailsCache` de `V-15`) y no cachear `None` en `PRIMARY_GPU_NAME`.

---

### [H5-11] Diferencias entre plataformas en permisos de directorios (`chmod 0o700` fatal en Unix), lockfiles sin `0o600`/timeout y errores fatales de arranque sin diálogo en Linux/macOS

- **Severidad:** Baja
- **Archivo y línea:**
  - `crates/speedia-engine/src/paths.rs:248-264` (`restrict_dir_permissions`)
  - `crates/speedia-core/src/lib.rs:78-108` (`ensure_private_dir`)
  - `crates/speedia-platform/src/instance_lock.rs:18-48` (`JournalFileLock`), `76-117` (`InstanceLock`)
  - `src-tauri/src/lib.rs:3455-3490` (`show_fatal_startup_error`)
- **Referencia previa:** `H2-05`, `V-11`, `W-01` (en Windows las fallas de ACL degradan a aviso no fatal y los errores fatales muestran `MessageBoxW`).
- **Qué ocurre y evidencia:**
  1. **Error fatal de `chmod 0o700` en Unix frente a aviso no fatal en Windows:**
     En Windows (`W-01`, `paths.rs:446-573`), si aplicar la ACL falla (p. ej. unidad USB portátil FAT32/exFAT o propietario distinto), se devuelve `Ok(Some(warning))` y la app arranca con aviso. En **Linux y macOS**, tanto `ensure_private_dir` (`core/lib.rs:102-106`) como `restrict_dir_permissions` (`paths.rs:248-257`) devuelven **`Err`** fatal ante cualquier fallo de `fs::set_permissions(..., 0o700)`, impidiendo iniciar SpeedIA en modo portable sobre discos externos FAT32/exFAT/NTFS-3G donde `chmod` devuelve `EPERM`/`ENOSYS`.
  2. **Salida silenciosa en errores fatales de arranque en Linux/macOS (`src-tauri/src/lib.rs:3455-3490`):**
     `show_fatal_startup_error` solo abre diálogo nativo bajo `#[cfg(target_os = "windows")]`. Al lanzar SpeedIA desde un lanzador de escritorio (AppImage/Dock/Finder sin consola) y fallar `resolve_paths` o `ensure_dirs_with_warnings`, la app termina en silencio con `exit(1)`.
  3. **`JournalFileLock` e `InstanceLock` omiten `ensure_private_dir`, comprobación de symlinks, modo `0o600` y timeout (`instance_lock.rs:25-48, 79-107`):**
     Ambos usan `fs::create_dir_all` (sin rechazo de symlinks ni `0o700`) y `OpenOptions` sin `.mode(0o600)` en Unix (dejando `restore.json.lock` y `speedia-instance.lock` en `0o644` con `umask 0022`). Además, `JournalFileLock::acquire` llama a `file.lock()` bloqueante sin timeout.

- **Cómo explotarlo o en qué condiciones falla:**
  Descomprimir SpeedIA en modo portable (`portable.flag`) en una memoria USB FAT32/exFAT y abrirlo en Linux o macOS: `chmod 0o700` falla y la aplicación de escritorio se cierra silenciosamente sin abrir ventana ni mostrar ningún mensaje de error.

- **Recomendación concreta:**
  - En Unix, si `verify_dir_writable(dir)` tuvo éxito pero `set_permissions(0o700)` falla por `PermissionDenied`/`Unsupported`/`ReadOnlyFilesystem` en sistemas de archivos portables, devolver un aviso `DirectoryPermissionsFailed` no fatal (igual que Windows D9).
  - Usar `ensure_private_dir`, rechazo de symlinks (`O_NOFOLLOW` / `symlink_metadata`) y `.mode(0o600)` en `JournalFileLock` e `InstanceLock`, y añadir timeout acotado con reintento a `JournalFileLock::acquire`.
  - Documentar (o implementar mediante `tauri-plugin-dialog`/diálogo nativo) la notificación visible de errores fatales de arranque en Linux/macOS.

---

### [H5-12] Desajustes funcionales y de UI con Ollama: `TelemetryPanel` culpa a `llama.cpp`, la bandeja puede relanzar el motor anterior, `pick_ollama_binary` no notifica al panel web y `handleLaunch` hereda parámetros GGUF

- **Severidad:** Baja
- **Archivo y línea:**
  - `crates/speedia-engine/src/telemetry.rs:559-575` (`poll_server_metrics`)
  - `ui/src/utils/telemetry.ts:68-85` (`formatTelemetryUnavailableReason`)
  - `ui/src/i18n/locales/en.json:713`, `ui/src/i18n/locales/es.json:713`
  - `src-tauri/src/tray.rs:607-624` (`TRAY_ID_TOGGLE_ENGINE`)
  - `src-tauri/src/lib.rs:1573-1589` (`pick_ollama_binary`)
  - `ui/src/App.tsx:1079-1114` (`handleLaunch` con Ollama), `ui/src/components/AdvancedParamsPanel.tsx:419, 581`
  - `crates/speedia-engine/src/ollama.rs:389-396`, `ui/src/utils/format.ts:96-109`
- **Referencia previa:** `UX-02` (corrigió textos que culpaban a `llama.cpp` en flags omitidos de Ollama, pero no en telemetría) y `UX-05` (añadió difusión de `preferred_engine_kind` al panel web en `set_engine_kind_for_state`, pero no en `pick_ollama_binary`).
- **Qué ocurre y evidencia:**
  1. **`TelemetryPanel` muestra error de `llama.cpp` con Ollama activo (`telemetry.rs:562-572`, `telemetry.ts:73`, `es.json:713`):**
     Aunque `poll_server_metrics` genera el texto en inglés `"Ollama does not expose a llama.cpp Prometheus /metrics endpoint."`, asigna el código `TelemetryUnavailableCode::MetricsUnsupportedByBuild`. En el frontend, `formatTelemetryUnavailableReason` prioriza `code` sobre `reason`, traduciéndolo a *"La compilación instalada de llama.cpp no soporta --metrics."* mientras el usuario está ejecutando Ollama.
  2. **«Iniciar motor» en la bandeja ignora el cambio de motor (`tray.rs:614-621`):**
     Si el usuario lanzó `llama.cpp`, lo detuvo, cambió el motor preferido a Ollama (`set_engine_kind`), y pulsa «Iniciar motor» en la bandeja, `state.manager.restart()` tiene éxito y arranca el antiguo `llama-server` en lugar de llamar a `launch_active_profile_from_tray` para Ollama (y viceversa).
  3. **`pick_ollama_binary` no difunde el cambio al panel web (`src-tauri/src/lib.rs:1573-1589`):**
     Cambia `settings.active_engine_kind = EngineKind::Ollama`, pero a diferencia de `set_engine_kind_for_state` (`1257-1259`), no llama a `temp_state.web_panel.broadcast_engine_status(...)`; un cliente SSE conectado al panel web mantiene `preferred_engine_kind: "llama_cpp"` desactualizado hasta recargar (el servidor sí rechaza `POST /api/engine/start` con 409 porque relee `engine.json`).
  4. **Contaminación de perfil GGUF y avisos en Modo Simple/Avanzado con Ollama:**
     - En `App.tsx:1089-1102`, al lanzar Ollama en Modo Simple (`handleLaunch(false)`), `baseProfile` proviene de `profilesResponse` calculado para el último `modelPath` GGUF seleccionado (incluyendo `mlock`, `cpu_moe`, `ubatch_size` y `ctx_size` de ese GGUF), divergiendo de `resolve_profile_ollama_config` (`src-tauri/src/lib.rs:1292-1334`).
     - En `AdvancedParamsPanel.tsx:419, 581`, cuando `engineKind === "ollama"`, los parámetros siguen evaluando `isParamSupported(param, supportedFlags)` contra los flags de `llama.cpp`, mostrando notas de flag no soportado de `llama.cpp`.
     - `format_ollama_command_preview` (`ollama.rs:389-396`) y `formatOllamaRunCommand` (`format.ts:96-109`) emiten sintaxis POSIX (`OLLAMA_HOST=127.0.0.1:11435 ollama ...`) incluso en Windows (donde PowerShell/`cmd.exe` no aceptan `VAR=val cmd`, análogo a `H2-10`).

- **Cómo explotarlo o en qué condiciones falla:**
  Escenarios reproducibles directamente en la interfaz de escritorio: lanzar Ollama y abrir el panel de Telemetría (muestra mensaje sobre `llama.cpp --metrics`); detener `llama.cpp`, cambiar a Ollama y pulsar «Iniciar motor» en la bandeja (arranca `llama.cpp`); o seleccionar binario Ollama con el panel web abierto.

- **Recomendación concreta:**
  - Añadir `TelemetryUnavailableCode::MetricsNotExposedByOllama` con traducciones `en`/`es` específicas para Ollama.
  - En `tray.rs:614`, comprobar `state.manager.snapshot().engine_kind == settings.active_engine_kind` antes de invocar `state.manager.restart()`.
  - Añadir `temp_state.web_panel.broadcast_engine_status(&temp_state.manager.snapshot());` en `pick_ollama_binary`.
  - En `App.tsx`, resolver el perfil de Ollama sin heredar parámetros específicos de un GGUF anterior, y en `AdvancedParamsPanel` no aplicar `supportedFlags` de `llama.cpp` cuando `engineKind === "ollama"`.

---

### [H5-13] Observaciones informativas: borde de tamaño en `inspect_state_file_schema` (Invariante 20), umbral térmico Linux `99.5 °C` / `dlopen` NVML y verificación de ausencia de `sudo`/shells

- **Severidad:** Informativa
- **Archivo y línea:**
  - `crates/speedia-core/src/lib.rs:285-315` (`inspect_state_file_schema`)
  - `crates/speedia-platform/src/linux.rs:357-368` (`parse_linux_thermal_millidegrees`), `1065-1118` (`LinuxNvmlLibrary::try_load`), `1171-1178` (`nvmlDeviceGetTemperature`)
  - Todos los `Command::new` del workspace (verificados en producción)
- **Qué ocurre y evidencia:**
  1. **Caso límite en protección de esquemas más nuevos (`core/lib.rs:297`):** `inspect_state_file_schema` lee el archivo con `read_bounded_utf8_file(path, max_bytes)` antes de extraer `"schema"`. Si una versión futura `v2` de SpeedIA ampliara el límite de tamaño de `restore.json` (> 64 KiB) o `engine.json` (> 256 KiB), una versión `v1` clasificaría el archivo como `CorruptOrInvalid` en lugar de `Newer`, habilitando su cuarentena (renombrado a `.corrupt.*.bak`).
  2. **Sensores y `dlopen` en Linux (`linux.rs:357-368, 1065-1178`):**
     - `parse_linux_thermal_millidegrees` descarta lecturas `> 99.5 °C`, lo que puede ocultar lecturas reales de `100 °C` en portátiles bajo carga de inferencia, mientras que `nvmlDeviceGetTemperature` (`1171-1178`) acepta cualquier `u32` sin cota de cordura.
     - `LinuxNvmlLibrary::try_load` (`1069-1074`) invoca `libc::dlopen("libnvidia-ml.so.1\0", RTLD_LAZY | RTLD_LOCAL)` con SONAME fijo y ABI C verificado (`NvmlUtilization`, `NvmlMemory`, `name_buf[95] = 0`, `dlclose` ante fallo de resolución de símbolos). A diferencia de Windows (`System32\nvml.dll`), `dlopen` en Linux respeta `LD_LIBRARY_PATH` del entorno del usuario (comportamiento estándar ELF; relevante tenerlo en cuenta en empaquetados AppImage).
     - `NVML_INSTANCE` (`1191`) es un `static OnceLock`, por lo que `Drop` nunca corre al salir (evitando problemas de `dlclose` en `atexit`), aunque cachea permanentemente `None` si falla al primer intento.
  3. **Confirmación positiva (sin `sudo` ni shells):** No existe ninguna invocación a `sudo`, `pkexec`, `doas`, `osascript`, `runas`, `/bin/sh`, `bash` ni `cmd /C` en código de producción en todo el repositorio.

- **Recomendación concreta:**
  - En `inspect_state_file_schema`, si el archivo supera `max_bytes`, inspeccionar un prefijo inicial acotado (p. ej. 4 KiB) buscando `"schema"` antes de degradarlo a `CorruptOrInvalid` para no cuarentenar archivos de versiones futuras más grandes.
  - Ampliar el techo térmico en `parse_linux_thermal_millidegrees` a `115.0 °C` (descartando valores ficticios como `>= 120 °C`) y añadir validación de cordura `1..=130` a la lectura NVML.

---

## 3. Evaluación invariante por invariante (Sección 7)

| # | Invariante | Estado | Justificación y evidencia (archivo y línea) |
| :-: | --- | :---: | --- |
| **1** | **Reversibilidad:** ningún cambio del sistema se aplica sin haber escrito antes su acción inversa en el journal | **Cumple** | `crates/speedia-platform/src/safety.rs:403-453` y `676-749` persisten `restore.json` atómicamente (`JournalFileLock` + `write_atomic_unique`) antes de `set_power_plan` y `set_process_priority` en Windows, Linux y macOS; si la escritura falla se aborta la mutación y si la mutación falla se revierte la entrada del journal. *(Salvedad menor: `safety.rs:666` asume `Normal` ante fallo genérico de `process_priority`.)* |
| **2** | **Restauración tras fallo:** si la app muere con un cambio activo, al reabrir se restaura el estado original y se avisa | **Cumple parcialmente** | `SystemGuard::recover_on_startup()` (`safety.rs:1088-1315`) se ejecuta en arranque Tauri (`src-tauri/src/lib.rs:3553`) y CLI (`crates/speedia-cli/src/main.rs:1931`), soportando `powerprofilesctl` de Linux (`restore.rs:39-46`) y mostrando banner/aviso. **Salvedad (`H5-09`):** `linux.rs:927-936` (`hidepid=2`) y `macos.rs:672` devuelven `true` ante `EPERM`, y `macos.rs:279-301, 659-691` no descarta zombis (`Z`), pudiendo omitir la recuperación si falta identidad del proceso. *(Comportamiento real en Linux/macOS: **No determinable** estáticamente.)* |
| **3** | **Sin procesos huérfanos:** si SpeedIA se cierra o falla, el motor termina también | **Incumple** *(macOS)* / **Cumple parcialmente** *(Linux)* | En Windows, `job_object.rs:274-383` usa Job Object con `KILL_ON_JOB_CLOSE`. En **macOS** (`job_object.rs:88-130`), no existe `PR_SET_PDEATHSIG` ni watchdog equivalente: ante crash/`SIGKILL`, `Drop` no corre y el motor queda huérfano (`H5-02`). En **Linux**, `PR_SET_PDEATHSIG(SIGTERM)` + hilo de vida completa (`job_object.rs:91-191`) cubre al hijo directo, pero no se hereda a nietos (`ollama runner`) ni aplica a comandos auxiliares de `linux.rs:691`/`macos.rs:526` (`H5-02`). |
| **7** | **Argumentos seguros:** ningún comando se construye concatenando texto para un shell | **Cumple** | Todas las invocaciones en producción (`manager.rs:1601`, `probe.rs:288`, `bench.rs:532`, `linux.rs:696`, `macos.rs:532`, `windows.rs:506`) pasan binario + `.args([...])` directamente sin shell. Las utilidades de SO en Linux y macOS se invocan con rutas absolutas (`/usr/bin/powerprofilesctl`, `/usr/bin/pmset`, `/usr/sbin/system_profiler`, `/usr/sbin/sysctl`, `/bin/ps`). |
| **8** | **Entradas no confiables:** GGUF, perfiles, respuestas de red, manifiestos de Ollama y archivos de estado se validan antes de usarse | **Cumple parcialmente** | `restore.json`, `engine.json` y manifiestos (64 KiB, `validate_ollama_model_name`) se acotan y validan (`restore.rs:142-190`, `discovery.rs:152-227`, `ollama.rs:600, 716-737`). **Brechas (`H5-03`, `H5-04`, `H5-06`):** `parse_ollama_tags_json`/`parse_ollama_ps_json` (`ollama.rs:491-568`) no validan `name` ni acotan campos; `manager.rs:1831, 1879` lee `/health` y `/slots` sin límite; `build_ollama_env` omite `EngineConfig::validate_parameters()`; y `discover_local_ollama_models` (`ollama.rs:638-689`) no acota directorios en niveles 1–3 y es *fail-open* ante errores de `file_type()`. |
| **9** | **Prioridad acotada:** nunca `REALTIME` | **Cumple** | `ProcessPriority` (`restore.rs:58-65`) solo admite `Normal`/`AboveNormal`/`High` (rechaza `"realtime"`). En Linux (`linux.rs:197-221, 871-889`) y macOS (`macos.rs:615-633`) solo se usan `nice` `0`, `-5` y `-10` vía `setpriority(PRIO_PROCESS, ...)`, sin APIs real-time (`sched_setscheduler`). |
| **10** | **Degradación segura:** si un detector falla, la app continúa con «desconocido» y avisa; sin `panic` ni estado a medias | **Cumple parcialmente** | Sin `.unwrap()` en producción y todos los detectores Unix degradan a `Detected::Unknown` o `PlatformError` controlado (`linux.rs`, `macos.rs`, `hardware.rs`). **Salvedades:** `chmod 0o700` falla de forma **fatal** y silenciosa en Unix sobre USB FAT32/exFAT (`paths.rs:248-257`, `core/lib.rs:102-106`, `lib.rs:3455-3490`, `H5-11`); `PRIMARY_GPU_NAME` cachea `None` para siempre (`macos.rs:746`, `H5-10`); `SPAWNER` en Linux memoriza hilo muerto en `OnceLock` (`job_object.rs:144-160`, `H5-01`); y un fallo de `preload_ollama_model` deja el motor en `Running` con `active_model` asignado (`manager.rs:1371-1390`, `H5-04`). |
| **20** | **Esquemas más nuevos:** un archivo de estado de un esquema posterior nunca se mueve, borra ni sobrescribe; la app trabaja en memoria y avisa | **Cumple** *(con salvedad menor)* | `RestoreJournal::load_from_path`/`save_to_path` (`restore.rs:274-319`), `load_settings_or_quarantine`/`save_settings` (`discovery.rs:251-323`) y `safety.rs:300-332, 855-867, 1088-1115` detectan `CoreError::NewerSchema` / `StateFileSchemaStatus::Newer` y dejan el archivo intacto sin cuarentenarlo ni borrarlo, avisando y operando sin mutar disco/SO. *(Salvedad menor `H5-13`: si un archivo de esquema futuro supera `MAX_RESTORE_JOURNAL_BYTES` o `MAX_ENGINE_SETTINGS_BYTES`, `inspect_state_file_schema` lo clasifica como `CorruptOrInvalid`.)* |
| **21** | **Fail-safe del sistema:** si el journal de restauración no se puede leer o escribir con seguridad, no se aplican cambios del sistema y el motor sigue arrancando | **Cumple** | `SystemGuard::apply_for_engine` (`safety.rs:288-334, 414-422, 694-702`) aborta toda mutación de energía y prioridad ante fallo de lock, lectura, corrupción, `NewerSchema` o escritura de `restore.json`, devolviendo avisos mientras `EngineManager::start_locked` (`manager.rs:495-503`) y `start_ollama_locked` (`619-627`) mantienen el motor en marcha. |
| **22** | **Ollama:** solo se lanza en `127.0.0.1`, con `OLLAMA_NO_CLOUD=1`; la ruta del binario no la fija el frontend con texto libre | **Cumple parcialmente** | `build_ollama_env` (`ollama.rs:215-243, 305-307`) y `validate_loopback_ollama_endpoint` (`760-774`) imponen `127.0.0.1` y `OLLAMA_NO_CLOUD=1`; `pick_ollama_binary` (`src-tauri/src/lib.rs:1544-1589`) usa diálogo nativo en Rust sin ruta libre desde el frontend. **Brechas (`H5-03`, `H5-04`, `H5-05`):** herencia sin limpiar de variables `OLLAMA_*` (incl. `OLLAMA_ORIGINS=*` y `OLLAMA_MODELS`), falta de `EngineConfig::validate_parameters()`, fallback silencioso a `PATH` en `discover_ollama_binary(Some(explicit))`, y cliente HTTP del supervisor sin bloqueo de redirecciones. |
| **23** | **Contención Unix:** solo se envían señales al grupo de procesos creado por SpeedIA para ese motor; no se puede alcanzar un PID o grupo ajeno | **Incumple** | Todos los llamadores (`manager.rs:954 -> 1123, 1652-1657`, `probe.rs:324-366`, `bench.rs:561-592`) cosechan al hijo con `wait()`/`try_wait()` **antes** de soltar `ProcessJobGuard`, permitiendo reutilización del PID/PGID antes de `kill(-pgid, SIGTERM/SIGKILL)`; además `ProcessJobGuard::attach` (`job_object.rs:48-58`) es público y no verifica `getpgid(pid) == pid` (`H5-01`). |

---

## 4. Comportamientos del código no mencionados o en conflicto con `CONTEXTO_AUDITORIA_SpeedIA.md` y la documentación

1. **Procesos externos omitidos en `CONTEXTO_AUDITORIA_SpeedIA.md` §5:** La tabla de procesos externos omite `/usr/sbin/sysctl` (usado en macOS en `crates/speedia-platform/src/macos.rs:693-705` para consultar `hw.memsize`) y los sondeos `ollama --version` (ejecutados sin caché cada vez que se llama a `list_engines`, `set_engine_kind`, `select_engine` o `get_ollama_status` en `src-tauri/src/lib.rs:1199-1203`).
2. **Contención Unix descrita como homogénea (`CONTEXTO_AUDITORIA_SpeedIA.md` §6 y §7 Invariante 3):** El documento indica *"grupo de procesos con `PDEATHSIG` en Unix"*, pero `PR_SET_PDEATHSIG` solo existe en Linux (`job_object.rs:102-121`); en macOS no existe mecanismo alguno ante `SIGKILL`/crash (`H5-02`), y en Linux `PDEATHSIG` no alcanza a procesos nietos como `ollama runner`.
3. **Prioridad de procesos sin privilegios en Linux y macOS (`CONTEXTO_AUDITORIA_SpeedIA.md` §10):** La sección 10 documenta que en macOS no se cambia el plan de energía por requerir privilegios, pero no menciona que elevar prioridad (`AboveNormal`/`High` → `nice -5/-10`, valor por defecto de SpeedIA) también exige `CAP_SYS_NICE`/`RLIMIT_NICE` en Linux y `root` en macOS, produciendo fallos `EACCES` en cada arranque normal (`H5-07`).
4. **Paridad de validación entre Ollama y `llama.cpp` (`CONTEXTO_AUDITORIA_SpeedIA.md` §6):** El documento afirma *"binario validado como el de llama.cpp, cliente loopback acotado"*. En el código real: (a) `discover_ollama_binary(Some(explicit))` hace fallback silencioso a `PATH` si falla la ruta explícita (`H5-05`); (b) Ollama no ejecuta `EngineConfig::validate_parameters()` (`H5-03`); (c) `spawn_process_with_env` hereda todas las variables `OLLAMA_*` del entorno del usuario (`H5-03`); (d) el cliente loopback del supervisor no bloquea redirecciones (`H5-04`); y (e) `get_ollama_status`/`list_engines` consulta activamente cualquier Ollama externo escuchando en `127.0.0.1:<ollama_port>/api/tags` aunque SpeedIA no lo haya lanzado.
5. **Desfase en `SECURITY.md` (`SECURITY.md:10, 14, 49`):** `SECURITY.md` menciona únicamente `llama-server` y «Windows adjustments / Windows safety toggles», omitiendo Ollama (`127.0.0.1`, `OLLAMA_NO_CLOUD=1`, política frente a `OLLAMA_ORIGINS`), `powerprofilesctl` en Linux y la contención Unix.
6. **Contradicción menor con `docs/FAQ.md` (`UX-02`):** `docs/FAQ.md:40` y `CORRECCIONES_ESTADO.md` (`UX-02`) indican que los mensajes en modo Ollama no culpan a `llama.cpp`, pero `TelemetryPanel` sigue mostrando *"La compilación instalada de llama.cpp no soporta --metrics"* cuando Ollama está corriendo (`H5-12`).
7. **Mensajes hardcodeados de Windows en `safety.rs` e i18n:** `safety.rs:459, 577, 591, 647, 932, 1149` y `en.json`/`es.json:367, 371, 377` muestran *"Windows"*, *"Modern Standby"* y *"powercfg /setactive"* también en Linux y macOS (`H5-08`).

---

## 5. Aspectos no determinables estáticamente y plan de verificación en máquinas reales

El código de Linux y macOS no puede validarse por completo mediante lectura estática ni pruebas unitarias en Windows (`CONTEXTO_AUDITORIA_SpeedIA.md` §10). Los siguientes comportamientos quedan declarados como **No determinables** y requieren comprobación en hardware real:

| Área no determinable estáticamente | Cómo verificarlo en máquina real |
| --- | --- |
| **Contención real `PR_SET_PDEATHSIG` y nietos en Linux** (comportamiento de `llama-server` y `ollama serve` + `ollama runner` tras `kill -9` a SpeedIA, y ausencia de muerte espuria al salir hilos Tokio/Tauri) | En Linux real: lanzar `llama-server` y luego `ollama serve` con un modelo cargado (verificando `ps -ef --forest` que exista `ollama runner`); enviar `SIGKILL` (`kill -9`) al PID de SpeedIA y comprobar a los 2 s si quedan procesos `llama-server`, `ollama` o `ollama runner` vivos. Repetir provocando salidas de hilos `spawn_blocking`. |
| **Comportamiento real de huérfanos y señales en macOS** | En macOS real: lanzar `llama-server` u `ollama serve` desde SpeedIA, enviar `kill -9` a `speedia` y confirmar con `ps` si el motor queda vivo (validando `H5-02` y una futura solución basada en `kqueue`/watchdog). |
| **`powerprofilesctl` real en Linux** (formatos exactos de `power-profiles-daemon` y `tuned-ppd`, estado `Degraded`, locales no ingleses, sesión SSH sin polkit, contenedores sin D-Bus) | En Ubuntu/Fedora reales (portátil y escritorio, con `LC_ALL=es_ES.UTF-8` y `LC_ALL=C`): ejecutar `speedia-cli system status`, forzar `Degraded` (térmico o lap-detected) y verificar `snapshot()` vs `apply_for_engine()`, simular crash (`kill -9` durante `run`) y comprobar `speedia-cli system recover`. Probar también con `power-profiles-daemon` detenido y en sesión SSH sin polkit. |
| **`setpriority(..., -5/-10)` sin privilegios en Linux y macOS** | Ejecutar `speedia-cli run` con usuario estándar (`ulimit -e` en `0` en Linux, y usuario no-`root` en macOS) y verificar la ocurrencia de `EACCES` (`H5-07`) y el comportamiento tras subir `RLIMIT_NICE` en `/etc/security/limits.conf`. |
| **Sensores Linux sysfs y `dlopen("libnvidia-ml.so.1")` real** | En Linux con NVIDIA propietario (y en otro equipo con AMD `amdgpu` + portátil > 99.5 °C bajo carga): ejecutar `speedia-cli detect --json` y `speedia-cli telemetry --once`; verificar si `system_gpus` reporta VRAM (confirmando `H5-10`), si `libnvidia-ml.so.1` carga correctamente en binario nativo y dentro de AppImage (revisando `LD_LIBRARY_PATH`), y si `thermal_zone` reporta temperaturas reales. |
| **Parsers reales de macOS (`pmset`, `system_profiler`, `sysctl`, `/bin/ps`)** | En macOS Apple Silicon e Intel, bajo locale inglés y español/alemán (`es_ES.UTF-8`, `de_DE.UTF-8`): capturar salidas crudas de `/usr/bin/pmset -g batt` (CA y batería), `/usr/sbin/system_profiler SPMemoryDataType -json`, `/usr/sbin/system_profiler SPDisplaysDataType -json` y `/bin/ps -ww -o lstart=,comm= -p <pid>` (incluyendo proceso zombi y ruta con doble espacio), contrastándolas con `speedia-cli detect --json` y tiempos de respuesta. |
| **Ollama en vivo en Linux y macOS** | Con `ollama.service` (systemd en Linux) o `Ollama.app` (macOS) ya corriendo en `11434`, y luego detenido: probar `get_ollama_status`, conflicto de puerto `11434`, lanzamiento en puerto alternativo `11435`, herencia con `OLLAMA_ORIGINS=*` exportado en shell (`curl -i -H "Origin: https://evil.test" http://127.0.0.1:11435/api/tags`), precarga de modelo real y escáner offline sobre `~/.ollama/models/manifests` con modelos de biblioteca y registros terceros. |
| **Empaquetado nativo, bandeja del sistema y modo portable FAT32/exFAT** | Probar AppImage y `.deb` en Wayland/X11 (GNOME con/sin AppIndicator, KDE) y `.dmg` en macOS (Gatekeeper, icono en barra de menús, diálogo nativo de `pick_ollama_binary`), y ejecutar modo portable (`portable.flag`) desde una unidad USB FAT32/exFAT para verificar `chmod 0o700` y salida de `show_fatal_startup_error` (`H5-11`). |
