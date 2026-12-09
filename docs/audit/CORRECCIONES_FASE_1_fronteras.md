# SpeedIA — Correcciones de auditoría · Fase 1: Fronteras de confianza: descargas, IPC, perfiles y archivos de estado

> **Antes de empezar:** lee `docs/audit/CORRECCIONES_00_REGLAS.md` (reglas y decisiones), `docs/audit/CORRECCIONES_ESTADO.md` (estado de cada hallazgo), `docs/plan/00_CONTEXTO.md` y `docs/plan/PROGRESO.md`. Ejecuta únicamente esta fase.

Hallazgos de esta fase: **13**. Atiéndelos **en el orden de la tabla**. El detalle completo de cada uno (archivo, línea, evidencia y recomendación) está en el informe indicado, en la sección con su ID.

| Orden | ID | Severidad | Hallazgo | Informe |
| :---: | --- | --- | --- | --- |
| 1 | `H-01` | Crítica | `extra_args` permite inyectar flags (bypass de `127.0.0.1` y del catálogo) y faltan los rangos máximos del catálogo | `AUDITORIA_pasada_1.md` |
| 2 | `H2-01` | Crítica | Descarga remota arbitraria, bypass de verificación y *path traversal* en `download_llama_release` | `AUDITORIA_pasada_2.md` |
| 3 | `H2-02` | Alta | Superficie IPC excesiva: ejecutables arbitrarios, rutas UNC, escritura arbitraria, `config.host` persistido antes de validar | `AUDITORIA_pasada_2.md` |
| 4 | `H-02` | Alta | Ejecución de binarios descargados sin aceptación y verificación *fail-open* | `AUDITORIA_pasada_1.md` |
| 5 | `H2-04` | Alta | Descompresión y descarga sin límites (zip/gzip bomb), permisos Unix sin máscara, reemplazo destructivo | `AUDITORIA_pasada_2.md` |
| 6 | `H2-06` | Media | Verificación incompleta: redirecciones sin lista permitida, SHA-256 degradado, aceptación pre-marcada en Modo Simple | `AUDITORIA_pasada_2.md` |
| 7 | `H2-05` | Alta | Fallback inseguro a `%TEMP%\speedia` sin aislamiento ni permisos restrictivos | `AUDITORIA_pasada_2.md` |
| 8 | `H3-08` | Alta | Archivos de estado sin cota de tamaño ni validación; manejo destructivo ante corrupción | `AUDITORIA_pasada_3.md` |
| 9 | `H2-08` | Media | Perfiles y JSON locales: lectura sin límite, `id`/`name` sin saneo, opciones IPC sin cotas | `AUDITORIA_pasada_2.md` |
| 10 | `H3-09` | Media | Escritura no atómica de `engine.json`, `.tmp` fijos y falta de bloqueo en archivos de estado | `AUDITORIA_pasada_3.md` |
| 11 | `H2-07` | Media | Capacidades de Tauri más amplias de lo necesario y CSP incompleta | `AUDITORIA_pasada_2.md` |
| 12 | `H2-10` | Baja | Escapado incompleto en `format_command_line` y falta de saneo visual (BiDi/ANSI/control) | `AUDITORIA_pasada_2.md` |
| 13 | `H2-12` | Informativa | Frontend sin XSS (sin acción) y observaciones menores de atomicidad | `AUDITORIA_pasada_2.md` |

## Instrucciones por hallazgo

### `H-01` — Crítica

**`extra_args` permite inyectar flags (bypass de `127.0.0.1` y del catálogo) y faltan los rangos máximos del catálogo.**

Lee la sección `[H-01]` de `docs/audit/AUDITORIA_pasada_1.md`.

Elimina `extra_args` de `EngineConfig` y `EngineLaunchRequest` en código de producción (**D8**); las pruebas con `fake_llama_server` usan variables de entorno de test. Valida en `validate_parameters()` los rangos mínimos y máximos del catálogo y restringe `override_tensors`. El host solo puede ser `127.0.0.1` (**D3**).

### `H2-01` — Crítica

**Descarga remota arbitraria, bypass de verificación y *path traversal* en `download_llama_release`.**

Lee la sección `[H2-01]` de `docs/audit/AUDITORIA_pasada_2.md`.

Cambia la IPC para recibir solo `(tag, asset_name)` y resuelve el resto contra un catálogo que consulta el backend (**D4**). Valida `asset_name` como un único componente de ruta (sin `/`, `\`, `..`, `:` ni nombres reservados de Windows). Rechaza `size_bytes == 0` y exige SHA-256. Restringe URL y redirecciones a hosts oficiales de GitHub. Borra siempre el archivo descargado ante error (guarda RAII). Persiste siempre con `accepted_by_user: false` (**D5**).

### `H2-02` — Alta

**Superficie IPC excesiva: ejecutables arbitrarios, rutas UNC, escritura arbitraria, `config.host` persistido antes de validar.**

Lee la sección `[H2-02]` de `docs/audit/AUDITORIA_pasada_2.md`.

Restringe `binary_path` a `llama-server(.exe)` y rechaza rutas UNC. `export_profile_json` no debe escribir en rutas arbitrarias (usa la ruta elegida por el diálogo nativo o una carpeta acotada). No persistas `config.host` en `engine.json` antes de validarlo.

### `H-02` — Alta

**Ejecución de binarios descargados sin aceptación y verificación *fail-open*.**

Lee la sección `[H-02]` de `docs/audit/AUDITORIA_pasada_1.md`.

Pasa a *fail-closed*: si un binario está bajo la carpeta de motores y el manifiesto no se puede leer o no lo acepta, no se ejecuta. Exige la aceptación en todos los puntos que ejecutan binarios (`probe_*`, `LlamaBenchDriver`, `spawn_server_process`), idealmente con un tipo `ApprovedEngineBinary`. Escribe `installed_engines.json` de forma atómica y no marques `accepted: true` para un `custom_binary_path` gestionado no aceptado.

### `H2-04` — Alta

**Descompresión y descarga sin límites (zip/gzip bomb), permisos Unix sin máscara, reemplazo destructivo.**

Lee la sección `[H2-04]` de `docs/audit/AUDITORIA_pasada_2.md`.

Pon límites de bytes descargados, de número de entradas y de tamaño descomprimido. Aplica máscara a los permisos Unix (sin SUID/SGID ni escritura global). Verifica que el archivo contiene `llama-server` antes de borrar `install_dir`. Maneja los symlinks de `.tar.gz` de forma explícita.

### `H2-06` — Media

**Verificación incompleta: redirecciones sin lista permitida, SHA-256 degradado, aceptación pre-marcada en Modo Simple.**

Lee la sección `[H2-06]` de `docs/audit/AUDITORIA_pasada_2.md`.

Lista permitida de hosts para redirecciones. El SHA-256 no se degrada en silencio: si falta, se rechaza. En Modo Simple la aceptación no viene pre-marcada y se muestra el SHA-256 (**D5**). Hacer visible el `cudart` compañero y robustecer la elección del asset.

### `H2-05` — Alta

**Fallback inseguro a `%TEMP%\speedia` sin aislamiento ni permisos restrictivos.**

Lee la sección `[H2-05]` de `docs/audit/AUDITORIA_pasada_2.md`.

Elimina el fallback a `%TEMP%\speedia` (**D6**): si no se resuelve el directorio del usuario, error claro. Fija permisos restrictivos en las carpetas de datos.

### `H3-08` — Alta

**Archivos de estado sin cota de tamaño ni validación; manejo destructivo ante corrupción.**

Lee la sección `[H3-08]` de `docs/audit/AUDITORIA_pasada_3.md`.

Pon un tope de tamaño (por ejemplo, 1 a 8 MiB) a todos los archivos de estado y valida `EngineConfig`/`Profile` al cargarlos. Un `profiles.json` corrupto no debe impedir lanzar perfiles integrados. Un `engine.json` corrupto no se resetea en silencio: se aparta como copia con aviso.

### `H2-08` — Media

**Perfiles y JSON locales: lectura sin límite, `id`/`name` sin saneo, opciones IPC sin cotas.**

Lee la sección `[H2-08]` de `docs/audit/AUDITORIA_pasada_2.md`.

Valida y sanea `Profile.id` y `name` (sin separadores de ruta ni caracteres de control) y acota las opciones que llegan por IPC.

### `H3-09` — Media

**Escritura no atómica de `engine.json`, `.tmp` fijos y falta de bloqueo en archivos de estado.**

Lee la sección `[H3-09]` de `docs/audit/AUDITORIA_pasada_3.md`.

Escritura atómica (temporal único + `sync_all` + `rename`) en `engine.json`, `profiles.json`, `bench_cache.json` y `tuner_checkpoint.json`, con nombres de temporal que no colisionen entre procesos.

### `H2-07` — Media

**Capacidades de Tauri más amplias de lo necesario y CSP incompleta.**

Lee la sección `[H2-07]` de `docs/audit/AUDITORIA_pasada_2.md`.

Reduce las capacidades de Tauri al mínimo necesario (sin `core:default` ni `dialog:default` completos) y completa la CSP (`base-uri`, `form-action`, `object-src`) evitando `'unsafe-inline'` si es posible.

### `H2-10` — Baja

**Escapado incompleto en `format_command_line` y falta de saneo visual (BiDi/ANSI/control).**

Lee la sección `[H2-10]` de `docs/audit/AUDITORIA_pasada_2.md`.

Mejora el escapado de `format_command_line` para que el comando copiable sea seguro en PowerShell y cmd, y sanea caracteres BiDi, ANSI y de control en las vistas críticas.

### `H2-12` — Informativa

**Frontend sin XSS (sin acción) y observaciones menores de atomicidad.**

Lee la sección `[H2-12]` de `docs/audit/AUDITORIA_pasada_2.md`.

Sin acción de seguridad; solo revisa las observaciones menores de atomicidad que ya cubren `H3-09` y `H-03`.

## Criterios de aceptación de la fase

- Ningún comando IPC acepta URL, ruta de binario, hash ni bandera de aceptación del frontend.
- Un `asset_name` con `..`, ruta absoluta o caracteres reservados es rechazado.
- Ningún binario no aceptado se ejecuta por ninguna ruta (GUI, CLI y manifiesto corrupto incluidos).
- Un perfil importado con argumentos fuera del catálogo se rechaza; el host solo puede ser `127.0.0.1`.
- Un archivo de estado enorme o corrupto no bloquea la app ni se sobrescribe sin aviso.

## Al terminar

1. Ejecuta la batería completa (ver `CORRECCIONES_00_REGLAS.md`, sección 4).
2. Actualiza `CORRECCIONES_ESTADO.md` y la sección "Correcciones de auditoría" de `docs/plan/PROGRESO.md`.
3. Haz commit.
4. Entrega el reporte y detente. No empieces la siguiente fase.
