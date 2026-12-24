# SpeedIA — Correcciones · Fase 9: Panel web y coherencia de motor

> Lee `CORRECCIONES_00_REGLAS.md`, `CORRECCIONES_E78_00_DECISIONES.md`, `CORRECCIONES_ESTADO.md` (en `docs/audit/`) y `docs/plan/PROGRESO.md`. Ejecuta solo esta fase, en el orden de la tabla. El detalle de cada hallazgo (archivo, línea, evidencia y recomendación) está en su informe.

| Orden | ID | Severidad | Hallazgo |
| :---: | --- | --- | --- |
| 1 | `H4-01` | Alta | El bloqueo por fallos es global y una página web ajena puede provocarlo |
| 2 | `H4-02` | Alta | La telemetría (`GET /api/telemetry` y SSE) sale sin redactar y `redact_local_paths` tiene huecos |
| 3 | `H4-06` | Media | El token "de un solo uso" es reutilizable, las sesiones no caducan y las expulsadas conservan su SSE |
| 4 | `H4-05` | Media | La cookie se comparte con otros puertos de `127.0.0.1` y los `GET` no validan `Sec-Fetch-Site` |
| 5 | `H4-04` | Media | `POST /api/engine/stop` incumple la invariante 26; ventanas TOCTOU en `start`; `tuner_running` desincronizado |
| 6 | `H4-03` | Media | `stop` no valida `Content-Type` y se aceptan cabeceras duplicadas |
| 7 | `H4-07` | Media | El apagado puede colgarse, agotamiento de conexiones y posible *deadlock* al iniciar el panel |
| 8 | `H6-03` | Media | Motor incoherente en bandeja, botón Reiniciar, modo avanzado y panel |
| 9 | `H4-08` | Baja | Los IDs opacos no se purgan ni se revalida que el modelo siga en una carpeta configurada |
| 10 | `H4-09` | Baja | Lecturas sin lock de IO y redacción de hasta ~12.8 MiB de logs en el runtime |
| 11 | `H4-10` | Baja | Detalles de HTTP: cabeceras de seguridad en 503/405, `413` frente a `400`, handshake y `Host` |
| 12 | `H6-07` | Baja | Las cifras de velocidad del panel no dicen si son medidas, estimadas o parciales |

## Instrucciones

- **`H4-01`** (`docs/audit/AUDITORIA_pasada_4.md`): Rechaza (403, sin contar) las peticiones `cross-site`/`same-site` antes de autenticar; cuenta solo intentos explícitos (`?t=` o cookie inválida); reinicia el limitador al rotar el token (D39).
- **`H4-02`** (`docs/audit/AUDITORIA_pasada_4.md`): Sanea la muestra y el snapshot de telemetría antes de serializar; endurece la redacción (`file://`, UNC con `/`, relativas, mayúsculas) con una tabla de casos como prueba.
- **`H4-06`** (`docs/audit/AUDITORIA_pasada_4.md`): Aplica D38: consumir el token en el primer intercambio, botón para generar un enlace nuevo, caducidad absoluta de sesión y cierre de los SSE de sesiones expulsadas.
- **`H4-05`** (`docs/audit/AUDITORIA_pasada_4.md`): Exige `Sec-Fetch-Site: same-origin` (cuando exista) en `GET /api/*` y `/events`; documenta que las cookies no se aíslan por puerto (D41).
- **`H4-04`** (`docs/audit/AUDITORIA_pasada_4.md`): Aplica D40 en `stop` (servidor y botón) y coordina el ciclo de vida con un lock o revalidación tras tomarlo.
- **`H4-03`** (`docs/audit/AUDITORIA_pasada_4.md`): Valida en ambos `POST` antes de leer el cuerpo (415) e itera con `get_all`.
- **`H4-07`** (`docs/audit/AUDITORIA_pasada_4.md`): Cancelación compartida para tareas `spawn_blocking`, `shutdown_timeout`, y un lock de ciclo de vida separado en `WebPanelController`.
- **`H6-03`** (`docs/audit/AUDITORIA_pasada_6.md`): Comprueba que el motor en marcha coincide con el elegido antes de reiniciar; difunde el estado tras `pick_ollama_binary`; en modo Ollama oculta o explica el explorador GGUF y el tuner.
- **`H4-08`** (`docs/audit/AUDITORIA_pasada_4.md`): Revalida al iniciar el motor, usa `lookup` sin insertar y regenera el registro al rotar.
- **`H4-09`** (`docs/audit/AUDITORIA_pasada_4.md`): Lee bajo los locks o desde una copia en memoria; mueve los logs a `spawn_blocking` con tope total.
- **`H4-10`** (`docs/audit/AUDITORIA_pasada_4.md`): Aplica la recomendación del informe.
- **`H6-07`** (`docs/audit/AUDITORIA_pasada_6.md`): Añade la etiqueta a las opciones de perfil del panel (invariante 24).

## Aceptación

- Una petición desde una página ajena no cuenta como fallo ni bloquea al usuario.
- Ninguna respuesta ni evento del panel contiene rutas locales.
- El enlace de acceso sirve una sola vez y las sesiones caducan.
- El panel no detiene ni inicia Ollama.
- Cada corrección tiene una prueba que falla antes y pasa después; batería completa en verde (`fmt`, `clippy -D warnings` y `-D clippy::unwrap_used`, `test`, `deny`, `audit`, y en `ui/` `typecheck`, `test`, `build`, `npm audit`).

## Al terminar

Actualiza `CORRECCIONES_ESTADO.md` y `PROGRESO.md`, haz commit, entrega el reporte y **detente**. Sin push ni etiquetas.
