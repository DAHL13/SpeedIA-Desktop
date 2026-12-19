# SpeedIA — Correcciones · Fase 7: hallazgos de la revisión de la Etapa 6

> **Antes de empezar:** lee `docs/audit/CORRECCIONES_00_REGLAS.md` (reglas y decisiones), `docs/audit/CORRECCIONES_ESTADO.md`, `docs/plan/00_CONTEXTO.md` y `docs/plan/PROGRESO.md` (incluye el reporte de la Etapa 6). Ejecuta únicamente esta fase.

Esta fase es corta: cuatro ítems que salieron de revisar el reporte de la Etapa 6 (explorador de modelos y telemetría). Se aplican las mismas reglas generales: verificar que cada problema sea real en el código (no lo des por cierto por lo que diga este documento), cambio mínimo, una prueba que falle antes y pase después, un commit por ítem con su ID (`fix(core): E6-01 ...`) y actualizar el estado después de cada uno.

## 1. Evidencia

| # | Observación |
| --- | --- |
| E1 | El `bench_cache.json` activo del usuario apareció apartado como `bench_cache.json.corrupt.1797643916399.4552.1.bak` (18-dic, 19:31), y al cargarlo con el código actual **no daba errores**. Hipótesis: un binario v0.1.1 encontró el esquema `speedia.bench_cache.v2`, que no conoce, lo trató como corrupto y lo movió a cuarentena. |
| E2 | La estimación de velocidad (`estimate_model_speed`) usa solo el ancho de banda de la RAM y un factor (`RAM_BANDWIDTH_EFFICIENCY = 0.79`) calibrado con dos mediciones de **un solo equipo** (Ryzen 5 7530U, DDR4-3200 de doble canal, gráficos integrados). |
| E3 | El Llama 3.2 3B se midió con el estado de energía `battery` (Windows en ahorro de energía). Con corriente (`ac`), `find_for_environment` exige coincidencia exacta de `power_state`, y el explorador muestra una **estimación** aunque exista una medición completa. |
| E4 | La temperatura que ofrece este equipo sale de una **zona térmica ACPI del sistema** (`\_TZ.TZS1`, 61 a 65 °C), no de la CPU ni de la GPU. |

## 2. Decisiones de producto

| # | Tema | Decisión |
| --- | --- | --- |
| D18 | Archivos de estado de un esquema **más nuevo** | Nunca se mueven a cuarentena, no se borran ni se sobrescriben. SpeedIA avisa ("creado por una versión más nueva de SpeedIA"), trabaja para ese almacén solo en memoria durante la sesión y **no escribe** en ese archivo. La cuarentena queda solo para archivos realmente corruptos (JSON inválido o que no pasan la validación de su propio esquema). |
| D19 | Medición con otro estado de energía | Para **mostrar** el rendimiento en el explorador: medición completa del mismo estado > medición completa de **otro** estado de energía, con etiqueta explícita ("medido con batería" / "medido con corriente") > parcial > estimado. Para **hidratar perfiles** al lanzar se mantiene la coincidencia exacta, porque una configuración afinada en ahorro de energía no debe aplicarse en silencio con corriente. |
| D20 | Alcance de la estimación | La estimación solo se muestra cuando los pesos se leen de la memoria del sistema (solo CPU o gráficos integrados con memoria compartida). Si el plan descarga capas a una GPU **dedicada**, se muestra "no se puede estimar con GPU dedicada". La estimación siempre se presenta como orientativa y calibrada en un equipo concreto. |

## 3. Hallazgos a corregir

| Orden | ID | Severidad | Origen | Problema |
| :---: | --- | --- | --- | --- |
| 1 | `E6-01` | Media | E1 | Un esquema de archivo más nuevo se trata como corrupto y se aparta |
| 2 | `E6-02` | Media | E2 | La estimación se muestra aunque el modelo vaya a una GPU dedicada |
| 3 | `E6-03` | Baja | E3 | Una medición completa con otro estado de energía se ignora |
| 4 | `E6-04` | Baja | E4 | La temperatura podría presentarse como de CPU o GPU |

## 4. Instrucciones por ítem

### `E6-01` — Media

**Problema:** al cargar un archivo de estado, un `schema` distinto del esperado se interpreta como corrupción y el archivo se aparta como `*.corrupt.*.bak`. Si el esquema es **posterior** al que el binario conoce (por ejemplo, una versión antigua abriendo `speedia.bench_cache.v2`), el usuario pierde en la práctica su caché sin haber hecho nada mal.

**Qué hacer (D18):**

1. Verifica primero en el código qué almacenes usan `load_or_quarantine` o equivalente (`bench_cache.json`, `tuner_checkpoint.json`, `model_scan_cache.json`, `profiles.json`, `engine.json`) y cómo comparan el esquema.
2. Distingue tres casos al cargar: **esquema igual** (validar y usar), **esquema anterior** (comportamiento actual de migración o invalidación con aviso; conserva una copia `*.vN.bak` en lugar de destruir los datos), **esquema posterior** (no tocar el archivo, avisar y usar solo en memoria, sin escribir).
3. Compara el esquema leyendo solo el campo `schema`, sin exigir que el resto del archivo valide, para no confundir "más nuevo" con "corrupto".
4. Propaga el aviso a la CLI y a la interfaz con el mismo mecanismo de avisos que ya se usa para la cuarentena.

**Prueba:** un archivo con `"schema": "speedia.bench_cache.v99"` queda **intacto byte a byte** tras cargar y tras intentar guardar; se devuelve un aviso; un archivo con JSON inválido sí se aparta; un esquema anterior se migra o invalida conservando la copia. Repite el caso para cada almacén que comparta el patrón.

### `E6-02` — Media

**Problema:** `estimate_model_speed` supone que cada token lee los pesos de la RAM. Con una GPU dedicada, el cuello de botella es el ancho de banda de la VRAM y la cifra sería muy errónea. El factor `0.79` y `MOE_SHARED_WEIGHT_FRACTION = 0.15` están calibrados con un solo equipo.

**Qué hacer (D20):**

1. Verifica en el código si la estimación ya considera el reparto del plan. Si no, haz que reciba el plan o el tipo de GPU y devuelva `Unavailable` con un motivo nuevo (por ejemplo, `DedicatedGpuOffload`) cuando haya capas en una GPU dedicada.
2. Deja intacto el caso de CPU y de gráficos integrados con memoria compartida.
3. Documenta en el código y en `PROGRESO.md` que las constantes se calibraron con un solo equipo, e indica cómo recalibrarlas.
4. Añade el texto del motivo en español e inglés y que la interfaz lo muestre ("no se puede estimar con GPU dedicada").

**Prueba:** un `HardwareFingerprint` con GPU dedicada y un plan con capas descargadas devuelve `Unavailable(DedicatedGpuOffload)`; un equipo con iGPU o solo CPU conserva la estimación actual (~20 tok/s para el 3B y ~13 tok/s para el 20B, con la tolerancia ya existente).

### `E6-03` — Baja

**Problema:** `resolve_model_performance` solo acepta una entrada de caché con el mismo `power_state`. El 3B medido con `battery` aparece como estimado con `ac`.

**Qué hacer (D19):**

1. Añade una búsqueda complementaria (por ejemplo, `find_for_environment_any_power_state`) que devuelva la entrada completa más reciente de **otro** estado de energía junto con ese estado.
2. En `resolve_model_performance`, usa el orden de D19. Añade la variante de rendimiento (por ejemplo, `MeasuredOtherPowerState { power_state, .. }`) y su etiqueta en la CLI y la interfaz, en español e inglés.
3. **No** uses esta búsqueda al hidratar perfiles para lanzar: ahí sigue la coincidencia exacta.

**Prueba:** una caché con una entrada completa en `battery` y consulta en `ac` devuelve la variante con etiqueta de estado de energía; la misma consulta con una entrada exacta en `ac` prefiere la exacta; la hidratación de perfiles con solo la entrada de `battery` sigue sin usarla.

### `E6-04` — Baja

**Problema:** la temperatura disponible procede de una zona térmica ACPI del sistema.

**Qué hacer:** comprueba cómo se etiqueta en el panel de telemetría, en `speedia-cli telemetry` y en el tooltip de la bandeja. Debe decir **"Temperatura de zona térmica del sistema"** (y su equivalente en inglés), con una explicación breve de que no es la de la CPU ni la de la GPU. Si no hay una zona fiable, sigue siendo "no disponible" con motivo.

**Prueba:** una prueba de la interfaz o de la CLI que falle si la etiqueta contiene "CPU" o "GPU" para este sensor.

## 5. Criterios de aceptación de la fase

- Abrir una versión nueva de un archivo de estado con un binario que no lo conoce **no lo mueve ni lo modifica**.
- Un modelo que se va a una GPU dedicada no muestra una estimación basada en la RAM.
- Con corriente, el explorador muestra la medición hecha con batería con su etiqueta, en lugar de una estimación.
- La temperatura nunca se presenta como de CPU o de GPU.
- La batería completa pasa: `cargo fmt`, `clippy -D warnings`, `cargo test --workspace`, y en `ui/`: `typecheck`, `test` y `build`.

## 6. Al terminar

1. Añade una sección **"Fase 7 (Etapa 6)"** a `docs/audit/CORRECCIONES_ESTADO.md` con una fila por ítem (`E6-01` a `E6-04`): estado, commit y nota.
2. Actualiza la sección "Correcciones de auditoría" de `docs/plan/PROGRESO.md`.
3. Haz commit, entrega el reporte (formato de `CORRECCIONES_00_REGLAS.md`, sección 4) y **detente**. No toques el backlog ni empieces la Etapa 7.

## 7. Prompt de arranque

```
Lee docs/audit/CORRECCIONES_00_REGLAS.md, docs/audit/CORRECCIONES_ESTADO.md,
docs/plan/00_CONTEXTO.md, docs/plan/PROGRESO.md y docs/audit/CORRECCIONES_FASE_7_etapa6.md.
Ejecuta únicamente la Fase 7 siguiendo las reglas generales. Aplica las decisiones
D18, D19 y D20. No toques el backlog.
Al terminar: actualiza CORRECCIONES_ESTADO.md y PROGRESO.md, haz commit,
entrégame el reporte y detente.
```
