# SpeedIA — Correcciones de auditoría · Fase 2: Sistema y procesos: restauración, energía, ciclo de vida del motor

> **Antes de empezar:** lee `docs/audit/CORRECCIONES_00_REGLAS.md` (reglas y decisiones), `docs/audit/CORRECCIONES_ESTADO.md` (estado de cada hallazgo), `docs/plan/00_CONTEXTO.md` y `docs/plan/PROGRESO.md`. Ejecuta únicamente esta fase.

Hallazgos de esta fase: **14**. Atiéndelos **en el orden de la tabla**. El detalle completo de cada uno (archivo, línea, evidencia y recomendación) está en el informe indicado, en la sección con su ID.

| Orden | ID | Severidad | Hallazgo | Informe |
| :---: | --- | --- | --- | --- |
| 1 | `H-06` | Alta | `powercfg` por ruta no cualificada (binary planting) y salida OEM decodificada como UTF-8 | `AUDITORIA_pasada_1.md` |
| 2 | `H-05` | Alta | Lectores de stdout/stderr se cortan con bytes no UTF-8 (`read_line`) | `AUDITORIA_pasada_1.md` |
| 3 | `H-07` | Media | Journal identifica procesos solo por PID; falsos positivos; validación incompleta | `AUDITORIA_pasada_1.md` |
| 4 | `H-03` | Alta | Sin exclusión entre instancias; `restore_all()` borra entradas ajenas; journal corrupto se sobrescribe | `AUDITORIA_pasada_1.md` |
| 5 | `H-04` | Alta | Carreras en `EngineManager` (start/stop/restart) y `llama-server` + `llama-bench` a la vez | `AUDITORIA_pasada_1.md` |
| 6 | `H-08` | Media | Carrera al asignar el Job Object, fallo silencioso en `llama-bench`, sondeos sin Job Object ni timeout | `AUDITORIA_pasada_1.md` |
| 7 | `H-12` | Media | Ciclo de vida de `llama-bench` y `start_autotune`: falsos OOM, sin timeout por trial, bloqueo ante pánico | `AUDITORIA_pasada_1.md` |
| 8 | `H-11` | Media | `idle_timeout` mata `llama-server` en plena inferencia si `/slots` no está habilitado | `AUDITORIA_pasada_1.md` |
| 9 | `H-09` | Media | Desincronización de `dry-run` puede omitir la restauración; perfil Ligero sobrescribe la prioridad global | `AUDITORIA_pasada_1.md` |
| 10 | `H-10` | Media | `supervisor_loop` ejecuta 3 `powercfg` bajo el mutex y crea un runtime Tokio por sondeo | `AUDITORIA_pasada_1.md` |
| 11 | `H-13` | Baja | Posible pánico por underflow en `Instant::now() - Duration` en `supervisor_loop` | `AUDITORIA_pasada_1.md` |
| 12 | `H-14` | Baja | Detección frágil de fallos de `mlock` (logs previos y espera fija de 50 ms) | `AUDITORIA_pasada_1.md` |
| 13 | `H-15` | Baja | Reporte engañoso ante `restore.json` corrupto, errores silenciados en rollback, rotación de logs | `AUDITORIA_pasada_1.md` |
| 14 | `H-16` | Informativa | Observaciones operativas: plan en batería, terminación brusca, `current_dir`, Job Object fuera de Windows | `AUDITORIA_pasada_1.md` |

## Instrucciones por hallazgo

### `H-06` — Alta

**`powercfg` por ruta no cualificada (binary planting) y salida OEM decodificada como UTF-8.**

Lee la sección `[H-06]` de `docs/audit/AUDITORIA_pasada_1.md`.

Resuelve `powercfg` con ruta absoluta (`GetSystemDirectoryW` + `powercfg.exe`), añade timeout y decodifica la salida con la página de códigos OEM (**D7**). Aplica **D2**: no cambiar el plan con batería salvo opción activada.

### `H-05` — Alta

**Lectores de stdout/stderr se cortan con bytes no UTF-8 (`read_line`).**

Lee la sección `[H-05]` de `docs/audit/AUDITORIA_pasada_1.md`.

Lee en bytes (`read_until(b'\n')` con tope por línea, por ejemplo 64 KiB, y tope total, por ejemplo 8 MiB), convierte con `from_utf8_lossy` y continúa hasta EOF. Afecta a `logs.rs` y `bench.rs`.

### `H-07` — Media

**Journal identifica procesos solo por PID; falsos positivos; validación incompleta.**

Lee la sección `[H-07]` de `docs/audit/AUDITORIA_pasada_1.md`.

Persiste la hora de creación del proceso e imagen esperada junto al PID. Sustituye `GetExitCodeProcess == STILL_ACTIVE` por `WaitForSingleObject(handle, 0)` y trata `ERROR_ACCESS_DENIED` como "no es nuestro proceso". Valida GUID estricto, `pid > 0` y tamaño máximo del journal. En `restore_all()` verifica `action.pid` y nunca eleves la prioridad por encima de la actual.

### `H-03` — Alta

**Sin exclusión entre instancias; `restore_all()` borra entradas ajenas; journal corrupto se sobrescribe.**

Lee la sección `[H-03]` de `docs/audit/AUDITORIA_pasada_1.md`.

Instancia única (plugin de Tauri para la app y mutex nombrado para la CLI). `restore_all()` solo toca entradas con su `owner_pid`. Un `restore.json` corrupto no se sobrescribe: se aparta como copia con aviso. Temporales únicos por proceso.

### `H-04` — Alta

**Carreras en `EngineManager` (start/stop/restart) y `llama-server` + `llama-bench` a la vez.**

Lee la sección `[H-04]` de `docs/audit/AUDITORIA_pasada_1.md`.

Serializa `start`/`stop`/`restart` en `EngineManager` y evita lanzar `llama-server` mientras corre `llama-bench` (y viceversa).

### `H-08` — Media

**Carrera al asignar el Job Object, fallo silencioso en `llama-bench`, sondeos sin Job Object ni timeout.**

Lee la sección `[H-08]` de `docs/audit/AUDITORIA_pasada_1.md`.

Aplica la recomendación del informe, con el cambio mínimo y una prueba que falle antes y pase después.

### `H-12` — Media

**Ciclo de vida de `llama-bench` y `start_autotune`: falsos OOM, sin timeout por trial, bloqueo ante pánico.**

Lee la sección `[H-12]` de `docs/audit/AUDITORIA_pasada_1.md`.

Aplica la recomendación del informe, con el cambio mínimo y una prueba que falle antes y pase después.

### `H-11` — Media

**`idle_timeout` mata `llama-server` en plena inferencia si `/slots` no está habilitado.**

Lee la sección `[H-11]` de `docs/audit/AUDITORIA_pasada_1.md`.

Aplica la recomendación del informe, con el cambio mínimo y una prueba que falle antes y pase después.

### `H-09` — Media

**Desincronización de `dry-run` puede omitir la restauración; perfil Ligero sobrescribe la prioridad global.**

Lee la sección `[H-09]` de `docs/audit/AUDITORIA_pasada_1.md`.

Aplica la recomendación del informe, con el cambio mínimo y una prueba que falle antes y pase después.

### `H-10` — Media

**`supervisor_loop` ejecuta 3 `powercfg` bajo el mutex y crea un runtime Tokio por sondeo.**

Lee la sección `[H-10]` de `docs/audit/AUDITORIA_pasada_1.md`.

Aplica la recomendación del informe, con el cambio mínimo y una prueba que falle antes y pase después.

### `H-13` — Baja

**Posible pánico por underflow en `Instant::now() - Duration` en `supervisor_loop`.**

Lee la sección `[H-13]` de `docs/audit/AUDITORIA_pasada_1.md`.

Aplica la recomendación del informe, con el cambio mínimo y una prueba que falle antes y pase después.

### `H-14` — Baja

**Detección frágil de fallos de `mlock` (logs previos y espera fija de 50 ms).**

Lee la sección `[H-14]` de `docs/audit/AUDITORIA_pasada_1.md`.

Aplica la recomendación del informe, con el cambio mínimo y una prueba que falle antes y pase después.

### `H-15` — Baja

**Reporte engañoso ante `restore.json` corrupto, errores silenciados en rollback, rotación de logs.**

Lee la sección `[H-15]` de `docs/audit/AUDITORIA_pasada_1.md`.

Aplica la recomendación del informe, con el cambio mínimo y una prueba que falle antes y pase después.

### `H-16` — Informativa

**Observaciones operativas: plan en batería, terminación brusca, `current_dir`, Job Object fuera de Windows.**

Lee la sección `[H-16]` de `docs/audit/AUDITORIA_pasada_1.md`.

Aplica **D1** (la ventana y la bandeja indican claramente que el motor sigue activo y que el plan de energía está modificado) y **D2**. Para el resto, solo documenta o deja un TODO registrado en `PROGRESO.md`.

## Criterios de aceptación de la fase

- Con `restore.json` corrupto o con dos instancias abiertas, el sistema no queda en un estado inconsistente.
- Tras un cierre forzado, al reabrir se restaura el plan de energía y la prioridad originales, aunque el PID se haya reciclado.
- `powercfg` se ejecuta solo desde `System32` y con timeout.
- Un byte inválido en la salida del motor no rompe el log ni el bench.
- No se puede lanzar `llama-server` y `llama-bench` a la vez, ni dos `start` simultáneos.

## Al terminar

1. Ejecuta la batería completa (ver `CORRECCIONES_00_REGLAS.md`, sección 4).
2. Actualiza `CORRECCIONES_ESTADO.md` y la sección "Correcciones de auditoría" de `docs/plan/PROGRESO.md`.
3. Haz commit.
4. Entrega el reporte y detente. No empieces la siguiente fase.
