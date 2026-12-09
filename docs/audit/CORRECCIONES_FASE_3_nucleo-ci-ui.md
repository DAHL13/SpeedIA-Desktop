# SpeedIA — Correcciones de auditoría · Fase 3: Núcleo (GGUF, planificador, autoajuste), CI, dependencias y interfaz

> **Antes de empezar:** lee `docs/audit/CORRECCIONES_00_REGLAS.md` (reglas y decisiones), `docs/audit/CORRECCIONES_ESTADO.md` (estado de cada hallazgo), `docs/plan/00_CONTEXTO.md` y `docs/plan/PROGRESO.md`. Ejecuta únicamente esta fase.

Hallazgos de esta fase: **16**. Atiéndelos **en el orden de la tabla**. El detalle completo de cada uno (archivo, línea, evidencia y recomendación) está en el informe indicado, en la sección con su ID.

| Orden | ID | Severidad | Hallazgo | Informe |
| :---: | --- | --- | --- | --- |
| 1 | `H3-01` | Alta | Lector GGUF: stack overflow por arrays anidados y acumulación excesiva de memoria | `AUDITORIA_pasada_3.md` |
| 2 | `H3-02` | Alta | DoS por CPU en el planificador con `block_count` enorme | `AUDITORIA_pasada_3.md` |
| 3 | `H3-03` | Alta | Doble descuento de la reserva del SO (falsos "No cabe") y GGUF multiparte | `AUDITORIA_pasada_3.md` |
| 4 | `H3-04` | Media | Planificación MoE, reparto de `-ngl` y cuantizaciones desconocidas | `AUDITORIA_pasada_3.md` |
| 5 | `H3-12` | Media | Pánico por overflow en `Instant::now() + remaining_budget` y en `(last_ok_ngl + ngl) / 2` | `AUDITORIA_pasada_3.md` |
| 6 | `H3-05` | Alta | `BenchRunParams` ignora `cpu_moe` y el parser de `llama-bench` rompe con JSONL o corchetes | `AUDITORIA_pasada_3.md` |
| 7 | `H3-06` | Media | Defectos en la búsqueda por pasos, regla del 3 %, backoff OOM y perfiles marcados como medidos | `AUDITORIA_pasada_3.md` |
| 8 | `H3-07` | Media | Colisiones en la clave de caché entre backends y reanudación inconsistente de checkpoints | `AUDITORIA_pasada_3.md` |
| 9 | `H3-10` | Media | DXGI descarta GPUs idénticas; WMI sin caché ni timeout; errores en clasificación de GPUs | `AUDITORIA_pasada_3.md` |
| 10 | `H2-03` | Alta | Inyección de comandos PowerShell, permisos globales y sobrescritura de releases en `release.yml` | `AUDITORIA_pasada_2.md` |
| 11 | `H2-09` | Media | GitHub Actions: acciones sin fijar por SHA, `ci.yml` sin `permissions`, sin auditoría automática, riesgos en `package-windows.ps1` | `AUDITORIA_pasada_2.md` |
| 12 | `H2-11` | Baja | Dependencias y licencias: `tar` con CVE no alcanzable, crates MPL-2.0 sin avisos, `rustls::crypto::ring` deprecado | `AUDITORIA_pasada_2.md` |
| 13 | `H3-14` | Media | Accesibilidad: contraste WCAG AA, patrón ARIA de teclado, `html[lang]` fijo, etiquetas duplicadas | `AUDITORIA_pasada_3.md` |
| 14 | `H3-15` | Baja | Textos en inglés sin localizar en modo español y redacción invertida en la nota de `mlock` | `AUDITORIA_pasada_3.md` |
| 15 | `H3-13` | Media | Brechas de cobertura de pruebas y ausencia de pruebas de componentes UI | `AUDITORIA_pasada_3.md` |
| 16 | `H3-11` | Informativa | Bloques `unsafe` verificados (sin acción, salvo observaciones menores) | `AUDITORIA_pasada_3.md` |

## Instrucciones por hallazgo

### `H3-01` — Alta

**Lector GGUF: stack overflow por arrays anidados y acumulación excesiva de memoria.**

Lee la sección `[H3-01]` de `docs/audit/AUDITORIA_pasada_3.md`.

Limita la profundidad de recursión al saltar arrays, acota `raw_entries` y valida arquitectura y tipo esperado antes de retener claves.

### `H3-02` — Alta

**DoS por CPU en el planificador con `block_count` enorme.**

Lee la sección `[H3-02]` de `docs/audit/AUDITORIA_pasada_3.md`.

Acota `n_layers` y los hiperparámetros a rangos razonables y elimina el escaneo lineal dentro de la búsqueda binaria de `find_max_context`.

### `H3-03` — Alta

**Doble descuento de la reserva del SO (falsos "No cabe") y GGUF multiparte.**

Lee la sección `[H3-03]` de `docs/audit/AUDITORIA_pasada_3.md`.

No descuentes dos veces `os_reserve` y soporta GGUF multiparte (`split.count > 1`) sumando el tamaño de todos los fragmentos.

### `H3-04` — Media

**Planificación MoE, reparto de `-ngl` y cuantizaciones desconocidas.**

Lee la sección `[H3-04]` de `docs/audit/AUDITORIA_pasada_3.md`.

Aplica la recomendación del informe, con el cambio mínimo y una prueba que falle antes y pase después.

### `H3-12` — Media

**Pánico por overflow en `Instant::now() + remaining_budget` y en `(last_ok_ngl + ngl) / 2`.**

Lee la sección `[H3-12]` de `docs/audit/AUDITORIA_pasada_3.md`.

Aplica la recomendación del informe, con el cambio mínimo y una prueba que falle antes y pase después.

### `H3-05` — Alta

**`BenchRunParams` ignora `cpu_moe` y el parser de `llama-bench` rompe con JSONL o corchetes.**

Lee la sección `[H3-05]` de `docs/audit/AUDITORIA_pasada_3.md`.

Incluye `cpu_moe` en `BenchRunParams` y haz el parser de `llama-bench` robusto: JSON y JSONL, y sin depender del primer `[` y el último `]`. Pruébalo con salidas reales.

### `H3-06` — Media

**Defectos en la búsqueda por pasos, regla del 3 %, backoff OOM y perfiles marcados como medidos.**

Lee la sección `[H3-06]` de `docs/audit/AUDITORIA_pasada_3.md`.

Aplica la recomendación del informe, con el cambio mínimo y una prueba que falle antes y pase después.

### `H3-07` — Media

**Colisiones en la clave de caché entre backends y reanudación inconsistente de checkpoints.**

Lee la sección `[H3-07]` de `docs/audit/AUDITORIA_pasada_3.md`.

Aplica la recomendación del informe, con el cambio mínimo y una prueba que falle antes y pase después.

### `H3-10` — Media

**DXGI descarta GPUs idénticas; WMI sin caché ni timeout; errores en clasificación de GPUs.**

Lee la sección `[H3-10]` de `docs/audit/AUDITORIA_pasada_3.md`.

Aplica la recomendación del informe, con el cambio mínimo y una prueba que falle antes y pase después.

### `H2-03` — Alta

**Inyección de comandos PowerShell, permisos globales y sobrescritura de releases en `release.yml`.**

Lee la sección `[H2-03]` de `docs/audit/AUDITORIA_pasada_2.md`.

Pasa `${{ inputs.tag }}` y `${{ github.ref_name }}` por variables de entorno, no interpoladas en el script. Permisos mínimos por job (no `contents: write` global). Que `workflow_dispatch` compile el tag indicado y evita sobrescribir releases con `--clobber`.

### `H2-09` — Media

**GitHub Actions: acciones sin fijar por SHA, `ci.yml` sin `permissions`, sin auditoría automática, riesgos en `package-windows.ps1`.**

Lee la sección `[H2-09]` de `docs/audit/AUDITORIA_pasada_2.md`.

Fija las acciones por SHA de commit, añade `permissions` a `ci.yml`, añade `cargo audit`/`cargo deny` y `npm audit` al CI y endurece `package-windows.ps1`.

### `H2-11` — Baja

**Dependencias y licencias: `tar` con CVE no alcanzable, crates MPL-2.0 sin avisos, `rustls::crypto::ring` deprecado.**

Lee la sección `[H2-11]` de `docs/audit/AUDITORIA_pasada_2.md`.

Actualiza `tar` a una versión sin el CVE, añade avisos de terceros para los crates `MPL-2.0` y migra lo deprecado de `rustls::crypto::ring` si es viable.

### `H3-14` — Media

**Accesibilidad: contraste WCAG AA, patrón ARIA de teclado, `html[lang]` fijo, etiquetas duplicadas.**

Lee la sección `[H3-14]` de `docs/audit/AUDITORIA_pasada_3.md`.

Corrige contraste a WCAG AA, el patrón ARIA de teclado, `html[lang]` dinámico y las etiquetas duplicadas.

### `H3-15` — Baja

**Textos en inglés sin localizar en modo español y redacción invertida en la nota de `mlock`.**

Lee la sección `[H3-15]` de `docs/audit/AUDITORIA_pasada_3.md`.

Aplica la recomendación del informe, con el cambio mínimo y una prueba que falle antes y pase después.

### `H3-13` — Media

**Brechas de cobertura de pruebas y ausencia de pruebas de componentes UI.**

Lee la sección `[H3-13]` de `docs/audit/AUDITORIA_pasada_3.md`.

Añade pruebas a los módulos sensibles que el informe lista y al menos pruebas básicas de componentes de la interfaz.

### `H3-11` — Informativa

**Bloques `unsafe` verificados (sin acción, salvo observaciones menores).**

Lee la sección `[H3-11]` de `docs/audit/AUDITORIA_pasada_3.md`.

Sin acción, salvo las observaciones menores que el informe señale.

## Criterios de aceptación de la fase

- GGUF malformados (anidación profunda, contadores enormes, multiparte) terminan rápido y sin abortar el proceso.
- Un modelo que cabe en VRAM ya no sale como "No cabe".
- El parser de `llama-bench` se prueba con salida JSON y JSONL, y los modelos MoE se miden con su opción.
- El workflow de release recibe la etiqueta por variable de entorno y con permisos mínimos por job.
- `cargo audit` y `npm audit` se ejecutan en el CI; la interfaz cumple contraste AA y no muestra textos sin traducir.

## Al terminar

1. Ejecuta la batería completa (ver `CORRECCIONES_00_REGLAS.md`, sección 4).
2. Actualiza `CORRECCIONES_ESTADO.md` y la sección "Correcciones de auditoría" de `docs/plan/PROGRESO.md`.
3. Haz commit.
4. Entrega el reporte y detente. No empieces la siguiente fase.
