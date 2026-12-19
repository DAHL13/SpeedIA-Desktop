# SpeedIA — Etapa 6: Explorador de modelos y telemetría

> **Antes de empezar:** lee `docs/plan/00_CONTEXTO.md` (reglas, decisiones y arquitectura), `docs/plan/PROGRESO.md` (estado actual) y `docs/audit/CORRECCIONES_00_REGLAS.md` (las lecciones de seguridad de la auditoría también aplican a código nuevo). Ejecuta únicamente esta etapa y detente al terminar.

**Objetivo:** elegir mejor el modelo y ver qué pasa mientras corre.

Esta versión sustituye a la anterior y está anclada al código existente en la versión `v0.1.2`.

---

## 1. Punto de partida (lo que ya existe)

Verifica cada punto en el código antes de apoyarte en él.

| Área | Qué hay hoy |
| --- | --- |
| Lectura de modelos | `speedia-core::gguf` (`read_model_info`, `ModelInfo`, `GgufMetadata`) con límites de memoria, profundidad y multiparte (`split_files_found/missing`). IPC `pick_model_file` y `plan_model`. **No hay escaneo de carpetas ni lista de modelos conocidos.** |
| Planificador | `speedia-core::planner`: decide si el modelo cabe, contexto máximo y alternativas. |
| Caché de benchmarks | `bench_cache.json` en esquema **v2**: `BenchCacheEntry { key, complete, steps_done, steps_total, report }`, con `BenchCacheStore::find_for_environment(&BenchCacheKey)` y `BenchCacheKey::build_full(...)`. Cada perfil indica si su cifra es medida o estimada (`is_estimated`). |
| Motor | `speedia-engine::manager` ya consulta `/health` y `/slots` de `llama-server`. **No hay lectura de métricas de velocidad.** |
| Sistema | `sysinfo` solo se usa en `speedia-platform` (detección de hardware). No hay muestreo continuo. |
| Bandeja | `src-tauri/src/tray.rs` (`tray_labels`, tooltip truncado a 120 caracteres). |
| Interfaz | Componentes: `EnginePanel`, `SimpleModePanel`, `AdvancedParamsPanel`, `TunerPanel`, `SystemSafetyPanel`, `DirectoryPermissionsBanner`. No hay panel de modelos ni de telemetría. |
| Detección | El tipo `Detected<T>` (conocido o desconocido con motivo) ya existe y debe reutilizarse para todo lo que pueda no estar disponible. |

---

## 2. Decisiones de producto (valores por defecto)

| # | Tema | Decisión |
| --- | --- | --- |
| D13 | Carpetas de modelos | El usuario elige las carpetas con el **diálogo nativo**; el frontend no envía rutas arbitrarias. Se guardan en la configuración (`engine.json` u otro archivo de estado con el mismo tratamiento de validación y escritura atómica). |
| D14 | Escaneo | Solo archivos `.gguf`; profundidad máxima 3; máximo 2000 archivos; **no se siguen enlaces simbólicos ni junctions**; se rechazan rutas UNC; se ignoran archivos `mmproj` y de tamaño 0; los fragmentos de un modelo multiparte se muestran como **un solo modelo**. Solo se leen cabecera y metadatos, nunca los pesos. |
| D15 | Rendimiento mostrado | Si hay un benchmark **completo** compatible con el entorno, se muestra lo **medido**. Si es **parcial**, se muestra con la etiqueta "parcial". Si no hay ninguno, se muestra una **estimación** claramente etiquetada. Nunca se mezclan sin etiqueta. |
| D16 | Telemetría | Muestreo **solo** con el panel de telemetría visible o con el motor activo, a intervalos de 1 a 2 segundos. En reposo, sin sondeo. GPU y temperatura son de mejor esfuerzo: si no están disponibles se muestra "no disponible en este equipo" con el motivo; nunca se ocultan ni fallan. |
| D17 | Métricas del servidor | Para los tokens por segundo se usa el endpoint de métricas del servidor, solo si la build lo soporta (detección por `--help`), siempre en `127.0.0.1`. |

---

## 3. Tareas

### 3.1 Explorador de modelos

- [ ] **Escáner** (`speedia-core`, módulo nuevo `models`): recorre las carpetas configuradas con los límites de D14, en un hilo aparte, con cancelación y tope de tiempo, y devuelve una lista de `ModelEntry`.
- [ ] **`ModelEntry`:** ruta, nombre, tamaño total (suma de fragmentos), arquitectura, cuantización, parámetros si constan, **denso o MoE** (y número de expertos activos si constan en los metadatos), contexto máximo del modelo, estado multiparte, y si **cabe** en el equipo (reutiliza `planner`).
- [ ] **Rendimiento (D15):** para cada modelo consulta la caché con `find_for_environment`. Si no hay entrada, calcula la estimación de la sección 3.2.
- [ ] **Caché del escaneo:** guarda los metadatos por `(ruta, tamaño, fecha de modificación)` para no releer los archivos si no cambiaron. Escritura atómica y límites de tamaño, como el resto de archivos de estado.
- [ ] **IPC:** comandos nuevos, con entradas acotadas y validadas: `add_model_folder`, `remove_model_folder`, `scan_models`, `list_models`. Ninguno acepta rutas libres del frontend.
- [ ] **Interfaz:** `ModelExplorerPanel` con lista ordenable y filtrable (por tamaño, cuantización, si cabe, medido o estimado), acciones **Optimizar** y **Lanzar** sobre un modelo, y mensajes claros cuando una carpeta no se puede leer. Textos en español e inglés, navegación por teclado y contraste AA.

### 3.2 Estimación orientativa de velocidad

- [ ] Fórmula: `tokens/s ≈ ancho_de_banda_efectivo ÷ bytes_leídos_por_token`.
  - **Ancho de banda:** de la velocidad y los canales de RAM detectados (`HardwareFingerprint`); si son desconocidos, no estimes y di "no se puede estimar".
  - **Bytes por token:** tamaño del modelo para uno denso; para un MoE, la fracción activa según los metadatos (expertos usados ÷ expertos totales), y si no constan, marca "desconocido".
  - **Factor de eficiencia:** constante documentada y calibrada con los datos reales de `docs/pruebas/` (3B Q4_K_M: ~20 tok/s; gpt-oss-20b MXFP4: ~13 tok/s con `-ngl 0`). Registra la calibración en `PROGRESO.md`.
- [ ] Siempre con la etiqueta `[estimado]`, y se reemplaza por lo medido (D15).
- [ ] **Prueba:** casos con valores conocidos y tolerancia explícita; el estimado nunca aparece sin etiqueta.

### 3.3 Telemetría

- [ ] **Muestreador** (`speedia-engine`, módulo nuevo `telemetry`), un único hilo con ciclo de vida controlado:
  - CPU y RAM del sistema y del **proceso del motor** (`sysinfo`, refrescando solo lo necesario).
  - Estado del motor (el que ya mantiene `manager`).
  - **Tokens por segundo:** leer el endpoint de métricas de `llama-server` (verifica la ruta y los nombres reales de las métricas contra una ejecución real; por ejemplo, métricas de tokens predichos y de prompt por segundo). Si hace falta un flag de arranque, añádelo **por el catálogo de parámetros**, detectado por `--help`, y solo cuando se necesite. Si no está disponible, muestra "no disponible", sin inventar valores.
  - **GPU y temperatura:** detrás del trait `Platform`, devolviendo `Detected<T>`. NVIDIA vía NVML cargado dinámicamente y opcional; en el resto, lo que el sistema ofrezca sin pedir permisos de administrador. En equipos como los de gráficos integrados AMD es esperable que salga "no disponible".
- [ ] **Política de muestreo (D16):** arranca al abrir el panel o al iniciar el motor y se detiene cuando el panel se oculta **y** el motor está detenido. En reposo, **cero sondeo**.
- [ ] **IPC y eventos:** un evento de muestra con carga útil acotada; el frontend se suscribe solo cuando el panel está visible (`visibilitychange`) y se desuscribe al salir.
- [ ] **Interfaz:** `TelemetryPanel` con valores actuales y una gráfica sencilla de los últimos minutos (memoria acotada, por ejemplo 300 puntos), mostrando cada métrica como "disponible" o "no disponible (motivo)".
- [ ] **Bandeja:** mini indicador en el tooltip (tokens/s y RAM) **solo con el motor activo**, actualizado como máximo cada 5 segundos y respetando el truncado de 120 caracteres de `tray_labels`.

### 3.4 Calidad y seguridad (aplicar las lecciones de la auditoría)

- [ ] Todas las entradas IPC con límites (número de carpetas, longitud de rutas, número de resultados); ninguna ruta libre del frontend.
- [ ] Sin `unwrap` ni indexado que pueda fallar en código de producción; aritmética con comprobaciones (suma de tamaños, conteos de fragmentos).
- [ ] Todo archivo de estado nuevo: tope de tamaño, validación de esquema, escritura atómica y cuarentena ante corrupción.
- [ ] Todo texto nuevo con claves de traducción en `es` y `en`, y paridad comprobada por test.
- [ ] Pruebas que fallen antes y pasen después, con `fake_llama_server` ampliado (endpoint de métricas) y los `.gguf` de `tests/fixtures/`.

---

## 4. Criterios de aceptación

- El explorador lista los modelos de una carpeta con datos correctos y sin leer pesos; un modelo multiparte aparece una sola vez; un enlace simbólico, una ruta UNC o un archivo corrupto no rompen el escaneo.
- Con `C:\Modelos` configurada, aparecen el Llama 3.2 3B y el gpt-oss-20b, cada uno con su rendimiento **medido** tomado de `bench_cache.json`, etiquetado como tal, y con el indicador de si cabe.
- Un modelo sin benchmark muestra una estimación etiquetada; uno con benchmark parcial lo indica.
- La telemetría muestra RAM, CPU y tokens/s con el motor activo; GPU y temperatura aparecen si el sistema los ofrece, y si no, como "no disponible" con motivo.
- Con el panel cerrado y el motor detenido, SpeedIA no hace ningún sondeo (probado).
- La batería completa pasa: `cargo fmt`, `clippy -D warnings`, `cargo test --workspace`, y en `ui/`: `typecheck`, `test` y `build`.

---

## 5. Al terminar

1. Verifica los criterios de aceptación.
2. Actualiza `docs/plan/PROGRESO.md`: estado de la etapa, cómo probarla, verificaciones reales (nombres reales de las métricas del servidor, qué datos de GPU y temperatura ofrece este equipo), la calibración de la estimación y las decisiones tomadas.
3. Haz commit.
4. Entrega el reporte y **detente**. No empieces la Etapa 7.
