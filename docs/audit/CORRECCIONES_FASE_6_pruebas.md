# SpeedIA — Correcciones · Fase 6: hallazgos de las pruebas reales

> **Antes de empezar:** lee `docs/audit/CORRECCIONES_00_REGLAS.md` (reglas y decisiones), `docs/audit/CORRECCIONES_ESTADO.md`, `docs/plan/00_CONTEXTO.md`, `docs/plan/PROGRESO.md` y `docs/pruebas/REPORTE_PRUEBAS_SpeedIA.md` (con sus datos en `docs/pruebas/datos/`). Ejecuta únicamente esta fase.

Esta fase corrige lo que dejaron las pruebas reales con un modelo ligero (Llama 3.2 3B Q4_K_M) y uno pesado (gpt-oss-20b MXFP4) en un Ryzen 5 7530U con gráficos integrados (Vulkan, llama.cpp b13091). Las pruebas se hicieron **solo con la CLI**; la aplicación de escritorio no se abrió. Se aplican las mismas reglas generales: verificar que cada problema sea real, cambio mínimo, una prueba que falle antes y pase después, un commit por ítem con su ID (`fix(tuner): T-01 ...`) y actualizar el estado después de cada uno.

## 1. Evidencia (resumen de lo observado)

| # | Observación | Fuente |
| --- | --- | --- |
| E1 | En el 20B, la **heurística inicial** de SpeedIA dio 11.2 tok/s de generación, **menos** que llama.cpp sin ajustes (12.40 con `llama-bench`). El informe presentó "+22.8 %" frente a su heurística; frente a los valores por defecto de llama.cpp la mejora real fue de ~+9 %. | `docs/pruebas/datos/salidas/` |
| E2 | En el 20B, la config elegida (`-ngl 0`) mejora la generación (**+8.95 %** el 11-dic y **+7.0 %** en una prueba alternada el 14-dic) y baja la lectura del prompt (**-6.85 %** y **-5.5 %**). Los valores absolutos del 14-dic fueron ~8 % menores que los del 11-dic en ambas configuraciones: solo se puede comparar dentro de una misma sesión. | `abab_pesado.txt` |
| E3 | En el 3B, el autoajuste (19 pasos planificados) **no encontró ninguna mejora** sobre la heurística (20.4 tok/s, `+0.0 %`); `-ngl 28` midió 19.6 (-4 %). | `speedia_bench_ligero.txt` y `speedia_bench_ligero_resume.txt` |
| E4 | El primer `bench` del 3B terminó por **presupuesto agotado** (600 s, 15 de 19 pasos): **no se guardó en `bench_cache.json`**. Tras `--resume` (paso 15 a 17 de 19, sin la nota de presupuesto), **sí se guardó** y la caché quedó con 2 entradas (`gpt-oss-20b` y `Llama 3.2 3B Instruct`). Un `bench` completo posterior **no borra** entradas anteriores. | consola del usuario |
| E5 | Con perfiles `builtin:*` no hidratados (bug P-01 de la CLI, ya corregido en el commit `a0242ca`), `profile list` y `run` usaban la heurística aunque la caché tuviera valores afinados, **sin avisar**. | informe de pruebas |
| E6 | La CLI imprime los perfiles con el formato de depuración de Rust: `-t Some(6) -ngl None`. | consola del usuario |
| E7 | Los tres perfiles generados muestran cifras casi idénticas (20.4 / 126.5), incluido `lightweight` con 3 hilos y 2K de contexto, sin indicar si son medidas o estimadas. En la segunda corrida, `long_context` cambió a 19.9 / 134.0 y `-t 6`. | consola del usuario |
| E8 | La barra de progreso terminó en `17/19`: planifica 19 pasos pero ejecuta 17 (se omiten pasos que no aplican, como la caché KV sin permitir pérdida de calidad). | consola del usuario |
| E9 | Con `-ngl 0` en el 20B, la GPU integrada seguía mostrando 91-97 % de uso durante la generación. **Hipótesis (sin confirmar):** llama.cpp sigue descargando a la GPU las operaciones de lotes grandes aunque los pesos estén en CPU. El tiempo de carga de 27.8 s (frente a 5.76 s) **no** es atribuible a `-ngl 0`: el equipo se reinició antes de esa medición (caché de disco en frío). | informe de pruebas |
| E10 | Tras un cierre normal del servidor apareció un aviso de entradas pendientes en el journal de restauración, con un PID inexistente (17048); las ejecuciones `--dry-run` repitieron el aviso y mostraron "Would journal and set process priority of PID 0". | informe de pruebas |

## 2. Decisiones de producto (valores por defecto)

| # | Tema | Decisión |
| --- | --- | --- |
| D10 | Referencia de comparación | El informe del autoajuste compara **contra los valores por defecto de llama.cpp** (sin flags de ajuste), medidos en la misma sesión, y además muestra el cambio frente a la heurística de SpeedIA. Esos valores por defecto son candidato inicial: si ganan, la recomendación es "no ajustar". |
| D11 | Resultados incompletos | Un autoajuste interrumpido por presupuesto guarda su mejor resultado parcial en la caché, marcado como **incompleto**. Los perfiles se hidratan con él, pero siempre con un aviso visible. Un resultado completo reemplaza a uno parcial. |
| D12 | Transparencia de cifras | Toda cifra de velocidad mostrada para un perfil indica si es **medida** o **estimada**. Nunca se copia el valor medido de otra configuración como si fuera de ésta. |

## 3. Hallazgos a corregir

| Orden | ID | Severidad | Origen | Problema |
| :---: | --- | --- | --- | --- |
| 1 | `T-01` | Alta | E1 | El informe compara contra la heurística de SpeedIA y no contra los valores por defecto de llama.cpp |
| 2 | `T-02` | Media | E4, E5 | Los resultados parciales no se guardan y la CLI no avisa de que no hubo caché |
| 3 | `T-03` | Media | E3, E4 | El presupuesto por defecto (600 s) no alcanza ni para un 3B y no se avisa antes de empezar |
| 4 | `T-04` | Media | E7 | Las cifras de los perfiles derivados no distinguen medidas de estimadas |
| 5 | `T-05` | Baja | E6 | La CLI muestra `Some(..)`/`None` al usuario |
| 6 | `T-06` | Baja | E8 | El contador de pasos muestra un total que no se alcanza |
| 7 | `T-07` | Baja | E9 | Posible candidato nuevo con GPU integrada: `--no-op-offload` (experimento) |
| 8 | `T-08` | Baja | E10 | Entrada obsoleta en el journal tras un cierre normal y avisos en `--dry-run` |

## 4. Instrucciones por ítem

### `T-01` — Alta

**Problema:** la referencia del informe ("Baseline (6.6 heuristic)") es la configuración que SpeedIA elige por reglas. En el 20B esa heurística fue ~10 % **más lenta** que llama.cpp sin ajustes, de modo que "+22.8 %" exageraba la mejora real y ocultaba que parte del trabajo del tuner fue recuperar una mala partida.

**Arreglo (D10):**

1. Añade como **primer candidato** la configuración de valores por defecto de llama.cpp: el `llama-bench` con la misma carga (`-p`, `-n`, `-r`) y **sin** `-t`, `-ngl`, `-b`, `-ub`, `-fa` ni los demás flags de ajuste. Mídela con el mismo número de repeticiones que el resto.
2. El informe final debe mostrar **dos deltas**: frente a los valores por defecto de llama.cpp y frente a la heurística de SpeedIA.
3. Si los valores por defecto ganan, o la mejora es menor al umbral de ruido del 3 %, el informe lo dice claramente: "los valores por defecto de llama.cpp ya son óptimos para este modelo y equipo". El perfil resultante debe poder expresarse con los flags mínimos.
4. Los perfiles `builtin:*` conservan sus parámetros, pero la comparación del informe y de la caché usa la referencia de D10.

**Prueba:** con el falso `llama-bench` de `tests/fixtures/`, un caso en que los defaults superan a la heurística y otro en que la heurística supera a los defaults; el informe debe mostrar los dos deltas con el signo correcto. Añade el candidato a la clave y al esquema de la caché de forma retrocompatible (si cambia el esquema, súbelo de versión y migra o invalida las entradas antiguas con aviso).

### `T-02` — Media

**Problema (E4, E5):** un autoajuste interrumpido por presupuesto solo guarda el checkpoint; `bench_cache.json` queda sin entrada para ese modelo, y `profile list`/`run` vuelven a la heurística **sin avisar**.

**Arreglo (D11):**

1. Al terminar por presupuesto, guarda en la caché la mejor configuración medida hasta el momento, con un campo `complete: false` (y `steps_done`/`steps_total`). Campo opcional, con `true` por defecto para entradas existentes.
2. La hidratación de perfiles (CLI y app) usa entradas parciales, con un aviso visible: "resultado parcial (X de Y pasos); ejecuta `bench --resume` para completarlo".
3. Un resultado completo reemplaza a uno parcial; un parcial **nunca** reemplaza a uno completo.
4. Al final de `bench`, el mensaje debe decir **explícitamente** si el resultado se guardó en la caché y si es completo o parcial, y cómo continuar.
5. Si `profile list` o `run` no encuentran entrada de caché para el modelo, deben decir "perfil heurístico, sin autoajuste en caché".

**Prueba:** un autoajuste con presupuesto agotado deja una entrada con `complete: false`; `profile list` la usa y avisa; luego un `--resume` completo la reemplaza con `complete: true`; un parcial posterior no sobrescribe al completo.

### `T-03` — Media

**Problema (E3, E4):** con ~40 s por ensayo, un modelo de 3B agotó 600 s en 15 de 19 pasos. El usuario no se entera hasta el final.

**Arreglo:**

1. **Estimación previa:** antes de empezar, mide el primer ensayo (el baseline) y estima el tiempo total (`pasos × tiempo del ensayo`). Si supera el presupuesto, avisa y sugiere `--budget-secs`.
2. **Presupuesto por defecto adaptativo:** `clamp(estimado × 1.2, 600, 1800)` segundos, con el valor explícito del usuario siempre prioritario.
3. **Búsqueda más eficiente sin romper la regla del 3 %:** reduce candidatos de hilos alrededor de la heurística (por ejemplo, la mitad, la heurística y los lógicos, máximo 3) y corta un paso cuando dos candidatos consecutivos no mejoran. Mantén las repeticiones completas para confirmar el ganador.
4. Documenta en `PROGRESO.md` el cambio de la búsqueda y por qué.

**Prueba:** el bench del falso `llama-bench` con ensayos de duración simulada debe (a) avisar antes de empezar si el estimado supera el presupuesto, y (b) terminar dentro del presupuesto por defecto cuando el estimado cabe. Verifica que la regla del ruido del 3 % y la prueba de OOM siguen pasando.

### `T-04` — Media

**Problema (E7):** las cifras de los perfiles derivados (`long_context`, `lightweight`) parecen copiadas del perfil medido, y cambian entre corridas sin explicación.

**Arreglo (D12):** verifica primero en el código cómo se calculan esas cifras. Todo perfil mostrado debe indicar `[medido]` o `[estimado]` junto a su velocidad. Si un perfil no se midió directamente, no debe mostrar la misma cifra que otro como si lo fuera: muestra la estimación con su etiqueta, o la omite. Aplica lo mismo a la interfaz de Tauri.

**Prueba:** un caso en que `lightweight` no se mide y su línea dice `[estimado]`, y otro en que sí se midió y dice `[medido]`.

### `T-05` — Baja

**Problema (E6):** `-t Some(6) -ngl None` es formato de depuración.

**Arreglo:** imprime `-t 6 -c 8192 -b 2048 -ub 512` y omite o muestra `auto` para los valores sin definir, con un formateador propio en lugar de `{:?}`. **Prueba:** un test de la salida de `profile list` y de `bench` que falle si aparece `Some(` o `None`.

### `T-06` — Baja

**Problema (E8):** el total de pasos mostrado (19) no coincide con los realmente ejecutados (17).

**Arreglo:** calcula el total tras decidir qué pasos aplican (o recalcula el denominador cuando se omite uno), de modo que el progreso termine en `N/N`. Evita también imprimir la misma línea de paso dos veces seguidas si no hay información nueva.

### `T-07` — Baja (experimento)

**Contexto (E9, hipótesis sin confirmar):** con `-ngl 0` en un backend con GPU, llama.cpp podría seguir descargando operaciones de lotes grandes a la GPU, lo que explicaría el uso de GPU observado y parte de la caída de lectura del prompt.

**Qué hacer:**

1. Verifica con `llama-bench --help` y `llama-server --help` del binario instalado si existe `--no-op-offload` (o equivalente) y si `llama-bench` lo acepta. **Si no existe, anótalo y cierra este ítem sin cambios.**
2. Si existe: añade, tras el paso de capas en GPU, un candidato extra **solo cuando `-ngl 0` ganó en un backend con GPU**. Adóptalo únicamente si mejora la generación o la lectura del prompt por encima del umbral del 3 % **sin** perder velocidad de generación.
3. Pasa el flag por el catálogo de parámetros como cualquier otro (riesgo "avanzado"), sin valores fijos en el código.

**Prueba:** el falso `llama-bench` debe cubrir (a) flag soportado y candidato adoptado, (b) flag no soportado y paso omitido con aviso.

### `T-08` — Baja

**Problema (E10):** tras un cierre normal quedó una entrada de prioridad con un PID inexistente en el journal; `--dry-run` repite avisos de recuperación y escribe "PID 0".

**Qué hacer:**

1. **Reproduce primero:** ejecuta `speedia-cli run` con un modelo pequeño, detén con `Ctrl+C` y revisa `speedia-cli system status`. Si el journal queda con entradas tras un cierre limpio, encuentra la causa y corrígela con prueba.
2. Si no se reproduce, anótalo como no reproducible.
3. En `--dry-run`: no avises de "cierre inesperado previo" si el journal no se modificó en esa ejecución, y sustituye "PID 0" por un texto como "el proceso del motor" cuando aún no existe.

## 5. Criterios de aceptación de la fase

- El informe de `bench` muestra el cambio frente a los valores por defecto de llama.cpp y frente a la heurística, y dice claramente si se guardó en la caché y si es completo o parcial.
- Un autoajuste interrumpido por presupuesto deja una entrada parcial utilizable y marcada; uno completo la reemplaza.
- `profile list`, `bench` y `run` no muestran `Some(`/`None`, e indican si cada cifra es medida o estimada.
- El presupuesto por defecto avisa y se adapta cuando el estimado no cabe.
- La batería completa pasa: `cargo fmt`, `clippy -D warnings`, `cargo test --workspace`, y en `ui/`: `typecheck`, `test` y `build`.

## 6. Al terminar

1. Añade una sección **"Fase 6 (pruebas)"** a `docs/audit/CORRECCIONES_ESTADO.md` con una fila por ítem (`T-01` a `T-08`): estado, commit y nota.
2. Actualiza la sección "Correcciones de auditoría" de `docs/plan/PROGRESO.md`.
3. Haz commit, entrega el reporte (formato de `CORRECCIONES_00_REGLAS.md`, sección 4) y **detente**. No toques el backlog.

## 7. Prompt de arranque

```
Lee docs/audit/CORRECCIONES_00_REGLAS.md, docs/audit/CORRECCIONES_ESTADO.md,
docs/plan/00_CONTEXTO.md, docs/plan/PROGRESO.md, docs/pruebas/REPORTE_PRUEBAS_SpeedIA.md
y docs/audit/CORRECCIONES_FASE_6_pruebas.md.
Ejecuta únicamente la Fase 6 siguiendo las reglas generales. Aplica las decisiones
D10, D11 y D12. No toques el backlog.
Al terminar: actualiza CORRECCIONES_ESTADO.md y PROGRESO.md, haz commit,
entrégame el reporte y detente.
```
