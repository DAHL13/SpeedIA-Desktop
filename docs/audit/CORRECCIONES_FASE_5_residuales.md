# SpeedIA — Correcciones de auditoría · Fase 5: residuales de la segunda verificación

> **Antes de empezar:** lee `docs/audit/CORRECCIONES_00_REGLAS.md` (reglas y decisiones), `docs/audit/AUDITORIA_verificacion_2.md` (informe de la segunda verificación sobre el commit `9ad8ff0`), `docs/audit/CORRECCIONES_ESTADO.md`, `docs/plan/00_CONTEXTO.md` y `docs/plan/PROGRESO.md`. Ejecuta únicamente esta fase.

La segunda verificación cerró 13 de los 15 ítems de la Fase 4 y dejó 2 como **parcialmente cerrados**, ambos con una regresión introducida por las propias correcciones. Esta fase es corta: dos ítems y un detalle trivial. Se aplican las mismas reglas generales (verificar que sea real, cambio mínimo, prueba que falle antes y pase después, un commit por ítem con su ID y actualizar el estado después de cada uno).

| Orden | ID | Severidad | Origen | Problema |
| :---: | --- | --- | --- | --- |
| 1 | `W-01` | Media | `V-11` | La verificación de propietario del directorio de datos en Windows es fatal y la salida es silenciosa |
| 2 | `W-02` | Media | `V-04` | Reanudar un checkpoint con `allow_kv_quality_loss = true` lo descarta y empieza desde cero |
| 3 | `W-03` | Baja | `V-11` | `run()` llama dos veces a `ensure_dirs()` seguidas |

## Decisión de producto

| # | Tema | Decisión por defecto |
| --- | --- | --- |
| D9 | Propietario inesperado del directorio de datos en Windows | **Es un aviso, no un error fatal.** SpeedIA continúa, muestra el aviso en el banner de la interfaz (nombre del directorio y SID del propietario) y lo registra. Solo es fatal si el directorio no se puede crear o escribir, y en ese caso se muestra un mensaje de error visible (nunca una salida silenciosa). |

## Instrucciones por ítem

### `W-01` — Media

**Ubicación:** `crates/speedia-engine/src/paths.rs` (`verify_windows_dir_owner`) y `src-tauri/src/lib.rs` (el `std::process::exit(1)` previo a crear la ventana); `src-tauri/src/main.rs` (`windows_subsystem = "windows"`).

**Problema:** `verify_windows_dir_owner` acepta solo coincidencia exacta con `[TokenUser, S-1-5-18, S-1-5-32-544]` y devuelve `Err(EngineError::VerificationFailed)`, a diferencia del resto de fallos de DACL, que devuelven `Ok(Some(warning))`. En `lib.rs` ese error termina el proceso antes de crear la ventana, y como en *release* el subsistema es `windows`, el usuario ve que la app simplemente no abre. Causa falsos fallos fatales en:

- **Modo portable** (`portable.flag`) en unidades externas NTFS movidas a otro PC: el SID propietario queda huérfano.
- **Entornos con Active Directory o migraciones** (`Domain Admins`, `TrustedInstaller`, `sIDHistory`).
- **Elevación UAC con otra cuenta administradora local.**

**Arreglo (D9):**

1. Que una discrepancia de propietario devuelva `Ok(Some(warning))` y se propague al banner de la interfaz, igual que los demás avisos de directorio.
2. Eliminar toda salida silenciosa: si queda algún error realmente fatal en el arranque (no se puede crear o escribir el directorio de datos), muestra un diálogo de error nativo o una ventana mínima con la causa y la ruta, y luego termina.
3. Mantén aplicada la DACL restrictiva cuando sea posible; el cambio solo afecta a qué se hace cuando el propietario no coincide.

**Prueba:** simula un propietario distinto (por una función inyectable o un doble de prueba del propietario) y comprueba que el resultado es un aviso, que la app sigue arrancando y que no se invoca `process::exit`. Añade otra prueba para el caso de directorio no escribible, verificando que se genera un error visible y no una salida silenciosa.

### `W-02` — Media

**Ubicación:** `src-tauri/src/lib.rs` (`start_autotune(..., resume: true)` y el cálculo de `checkpoint.compatible`) y `ui/src/components/TunerPanel.tsx`.

**Problema:** tras `V-04`, un checkpoint creado con `allow_kv_quality_loss = true` se marca como compatible, pero `cp.options` no llega a `TunerPanel` ni se hereda en `start_autotune(..., resume: true)`. Al pulsar **Reanudar** tras reabrir la app o cambiar entre modo Simple y Avanzado, se envía `allow_kv_quality_loss: false`, y `tuner.rs` descarta y sobrescribe el checkpoint, perdiendo el progreso.

**Arreglo:**

1. Al reanudar, heredar las opciones del checkpoint (`cp.options`) en lugar de las del estado de la interfaz.
2. Exponer `cp.options` a `TunerPanel` para que la casilla y el resto de opciones reflejen lo que se va a reanudar, y deshabilitar su edición mientras exista un checkpoint reanudable.
3. Si el usuario quiere cambiar las opciones, debe descartar el checkpoint de forma explícita (con confirmación).

**Prueba:** un checkpoint con `allow_kv_quality_loss = true` y `resume: true` conserva su estado y no se reinicia; la interfaz refleja las opciones del checkpoint.

### `W-03` — Baja

**Ubicación:** `src-tauri/src/lib.rs`, en `run()` justo antes de `AppEngineState::with_platform`. **Arreglo:** elimina la llamada duplicada a `ensure_dirs()`; deja la que se hace dentro de `with_platform` o la de `run()`, pero no ambas.

## Anotar en el backlog (sin corregir en esta fase)

Añade una línea a `docs/audit/BACKLOG_AUDITORIA.md`, en la sección de bajos:

- `H3-04` (residual): en `planner.rs`, para modelos MoE con RAM libre en la franja de ~25.5 a 29 GiB, el planificador recomienda `--cpu-moe` pero deja `plan.{fits,status,ram,vram}` calculados con el reparto sin `--cpu-moe`. No hay prueba que ejercite esa franja (los tests saltan de 20 a 48 GiB).

## Criterios de aceptación de la fase

- Un propietario inesperado del directorio de datos produce un aviso visible y la app arranca.
- Ningún error de arranque termina el proceso sin mostrar un mensaje al usuario.
- Reanudar un checkpoint con `allow_kv_quality_loss = true` conserva el progreso, también tras reabrir la app o cambiar de modo.
- La batería completa pasa: `cargo fmt`, `clippy -D warnings`, `cargo test --workspace`, y en `ui/`: `typecheck`, `test` y `build`.

## Al terminar

1. Añade una sección **"Fase 5 (residuales)"** a `docs/audit/CORRECCIONES_ESTADO.md` con una fila por ítem (`W-01` a `W-03`): estado, commit y nota.
2. Actualiza la sección "Correcciones de auditoría" de `docs/plan/PROGRESO.md`.
3. Haz commit, entrega el reporte (formato de `CORRECCIONES_00_REGLAS.md`, sección 4) y **detente**.

## Prompt de arranque

```
Lee docs/audit/CORRECCIONES_00_REGLAS.md, docs/audit/AUDITORIA_verificacion_2.md,
docs/audit/CORRECCIONES_ESTADO.md, docs/plan/00_CONTEXTO.md, docs/plan/PROGRESO.md
y docs/audit/CORRECCIONES_FASE_5_residuales.md.
Ejecuta únicamente la Fase 5 siguiendo las reglas generales. Aplica la decisión D9.
Al terminar: actualiza CORRECCIONES_ESTADO.md y PROGRESO.md, haz commit,
entrégame el reporte y detente.
```
