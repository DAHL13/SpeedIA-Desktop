# SpeedIA — Correcciones · Fase 10: Motores y procesos: Ollama, Linux y macOS

> Lee `CORRECCIONES_00_REGLAS.md`, `CORRECCIONES_E78_00_DECISIONES.md`, `CORRECCIONES_ESTADO.md` (en `docs/audit/`) y `docs/plan/PROGRESO.md`. Ejecuta solo esta fase, en el orden de la tabla. El detalle de cada hallazgo (archivo, línea, evidencia y recomendación) está en su informe.

| Orden | ID | Severidad | Hallazgo |
| :---: | --- | --- | --- |
| 1 | `H5-03` | Alta | Ollama hereda las variables `OLLAMA_*` del usuario (incluida `OLLAMA_ORIGINS=*`) y no valida los parámetros |
| 2 | `H6-02` | Media | Regresión de `H-01`: los parámetros de Ollama no se validan contra el catálogo |
| 3 | `H5-01` | Alta | En Unix se envía `kill(-pgid)` después de cosechar el PID (riesgo de matar un grupo ajeno) |
| 4 | `H5-02` | Alta | Sin contención ante caída abrupta en macOS y contención incompleta de nietos en Linux |
| 5 | `H5-04` | Media | Cliente HTTP sin `Policy::none()` ni cuerpo acotado; precarga en un Ollama ajeno; falso `Running` |
| 6 | `H5-05` | Media | Una ruta explícita inválida de Ollama cae en silencio al `PATH` |
| 7 | `H5-06` | Media | El escáner de manifiestos no acota todos los niveles y la comprobación de enlaces es *fail-open* |
| 8 | `H5-09` | Media | `EPERM` se trata como proceso vivo y macOS no excluye zombis |
| 9 | `H5-07` | Media | Subir prioridad falla siempre sin permisos en Linux y macOS |
| 10 | `H5-08` | Media | Linux ignora `Degraded`, falta `LC_ALL=C` y hay textos de Windows |
| 11 | `H5-10` | Media | Detección de hardware incompleta en Linux y macOS |
| 12 | `H5-11` | Baja | Permisos, lockfiles y errores de arranque difieren entre plataformas |
| 13 | `H5-12` | Baja | Desajustes de interfaz con Ollama (telemetría culpa a llama.cpp, bandeja relanza el motor anterior) |
| 14 | `H5-13` | Informativa | Borde de tamaño al inspeccionar el esquema y umbral térmico |

## Instrucciones

- **`H5-03`** (`docs/audit/AUDITORIA_pasada_5.md`): Aplica D42 y llama a `validate_parameters()` al inicio de `build_ollama_env` (resuelve también H6-02).
- **`H6-02`** (`docs/audit/AUDITORIA_pasada_6.md`): Ciérralo junto con H5-03, con pruebas de los límites que indica el informe.
- **`H5-01`** (`docs/audit/AUDITORIA_pasada_5.md`): Termina y desarma la guarda **antes** de `wait()`; para detectar la salida espontánea usa `waitid(..., WNOWAIT)`; no señales grupos ya cosechados.
- **`H5-02`** (`docs/audit/AUDITORIA_pasada_5.md`): Corrige grupos y tiempos de espera en los comandos auxiliares y sondeos. Para macOS aplica D43: **documentar** la limitación, sin construir un proceso vigilante ahora.
- **`H5-04`** (`docs/audit/AUDITORIA_pasada_5.md`): Sin redirecciones, lecturas acotadas, puerto libre antes de relanzar, hijo vivo antes de precargar o descargar, y estado visible si falla.
- **`H5-05`** (`docs/audit/AUDITORIA_pasada_5.md`): Falla explícitamente; canonicaliza y vuelve a validar la ruta resuelta.
- **`H5-06`** (`docs/audit/AUDITORIA_pasada_5.md`): Presupuesto de entradas en todos los niveles y comprobaciones *fail-closed*.
- **`H5-09`** (`docs/audit/AUDITORIA_pasada_5.md`): `EPERM` significa "no es nuestro"; descarta estados `Z`.
- **`H5-07`** (`docs/audit/AUDITORIA_pasada_5.md`): Aplica D44.
- **`H5-08`** (`docs/audit/AUDITORIA_pasada_5.md`): Filtra perfiles degradados, fija `LC_ALL=C` y neutraliza los textos.
- **`H5-10`** (`docs/audit/AUDITORIA_pasada_5.md`): Aplica la recomendación del informe (VRAM NVIDIA, deduplicación, `LC_ALL=C`, caché).
- **`H5-11`** (`docs/audit/AUDITORIA_pasada_5.md`): Aviso no fatal como en D9, `0o600` y tiempo de espera en los locks.
- **`H5-12`** (`docs/audit/AUDITORIA_pasada_5.md`): Aplica la recomendación; coordina con H6-03 si ya está hecho.
- **`H5-13`** (`docs/audit/AUDITORIA_pasada_5.md`): Inspecciona un prefijo acotado antes de declarar corrupto; revisa el techo térmico.

## Aceptación

- Ollama arranca sin ninguna variable `OLLAMA_*` heredada salvo `OLLAMA_MODELS` válida.
- Los parámetros fuera de rango se rechazan en ambos motores.
- No se envían señales a un grupo cuyo líder ya fue cosechado.
- La limitación de macOS queda documentada, sin prometer lo contrario.
- Cada corrección tiene una prueba que falla antes y pasa después; batería completa en verde (`fmt`, `clippy -D warnings` y `-D clippy::unwrap_used`, `test`, `deny`, `audit`, y en `ui/` `typecheck`, `test`, `build`, `npm audit`).

## Al terminar

Actualiza `CORRECCIONES_ESTADO.md` y `PROGRESO.md`, haz commit, entrega el reporte y **detente**. Sin push ni etiquetas.
