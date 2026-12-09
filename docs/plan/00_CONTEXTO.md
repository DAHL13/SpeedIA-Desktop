# SpeedIA — Local AI Tuner & Launcher

Contexto general para el agente de desarrollo · v1 · Diciembre 2026

> Este archivo se lee en **todas** las etapas. Lo específico de cada etapa está en su propio archivo (`ETAPA_N_*.md`) y el estado actual del proyecto en `PROGRESO.md`.

---

## 0. Cómo trabajar (leer primero)

Eres el agente que construye SpeedIA. Este documento y el de tu etapa son tu fuente de verdad. Reglas de trabajo:

1. **Una etapa a la vez, en orden.** Al terminar una etapa, detente, entrega el reporte (sección 12) y espera confirmación antes de empezar la siguiente.
2. **Verifica antes de usar.** Los flags de llama.cpp se comprueban con `--help` del binario instalado; las versiones de crates y paquetes, en su registro oficial; las APIs de Tauri, en su documentación oficial. No inventes flags, nombres de assets de releases ni firmas de API. Si algo de este plan contradice lo que verificas, gana lo verificado y lo reportas.
3. **Cambios pequeños y commits frecuentes** (Conventional Commits).
4. **Todo cambio del sistema** (plan de energía, prioridad de proceso) pasa por el mecanismo de restauración de la sección 6.4. Nada se aplica si no se puede revertir.
5. **Idioma:** código, comentarios, commits y documentación técnica en inglés. Textos de la interfaz localizados (es/en) desde el primer día.
6. **Ambigüedades:** si afectan la arquitectura, pregunta. Si son un detalle menor, elige la opción más simple y anótala en el reporte.
7. **Sin telemetría y sin red** salvo lo permitido en 6.8.
8. **Prueba lo que escribes.** Cada etapa termina con el proyecto compilando y los tests pasando.
9. **Tu memoria es el repositorio.** Cada etapa se ejecuta en una conversación nueva, así que no recuerdas las anteriores. Antes de empezar lee `docs/plan/PROGRESO.md`; al terminar, actualízalo (sección 12) y haz commit. Si algo que necesitas no está ahí ni en el código, pregunta en lugar de suponerlo.
10. **Alcance:** ejecuta solo tu etapa. Si descubres trabajo pendiente de una etapa anterior o de una posterior, anótalo en `PROGRESO.md` en vez de resolverlo por tu cuenta, salvo que bloquee tu etapa.

---

## 1. Resumen del proyecto

**SpeedIA** es una aplicación de escritorio que detecta el hardware del equipo, mide el rendimiento real y configura el motor de inferencia local (llama.cpp) para sacar el máximo provecho a cualquier modelo de IA, desde un 3B en una laptop hasta un 20B o más en un equipo potente. Se puede usar en modo simple (un clic) o en modo avanzado (todos los parámetros editables). Se distribuirá como proyecto de código abierto en GitHub.

**Principios**

- **Medir, no suponer:** el bench es la fuente de verdad; las reglas fijas se mantienen al mínimo.
- **Fácil primero, potente después:** modo simple y modo avanzado.
- **Agnóstica al modelo y al hardware.**
- **Transparente:** siempre muestra el comando que genera y explica cada parámetro.
- **Ligera:** muy poca RAM y CPU propias; la telemetría se muestrea solo cuando hace falta.
- **Reversible y segura:** todo cambio temporal del sistema se revierte, incluso tras un cierre inesperado.
- **Compartible:** portable, configuraciones exportables, núcleo independiente del sistema operativo.

---

## 2. Decisiones ya tomadas (no reabrir)

| Tema | Decisión |
| --- | --- |
| Nombre | SpeedIA (subtítulo: Local AI Tuner & Launcher) |
| Interfaz | Ambas: ventana de escritorio y bandeja del sistema con panel web local |
| Motor | llama.cpp primero; Ollama después (etapa posterior) |
| Telemetría | Completa: estado, RAM, tokens/s, CPU, GPU y temperatura (GPU y temperatura donde el sistema lo permita) |
| Tecnología | Tauri 2 (núcleo en Rust) |
| Sistemas operativos | Diseño multiplataforma, empezando por Windows |
| Repositorio de resultados por hardware | Etapa posterior; por ahora solo exportar e importar JSON |
| Licencia | MIT |

---

## 3. Stack y estructura del repositorio

**Stack**

- Rust estable (edición vigente) y Tauri 2.
- Interfaz: TypeScript + React + Vite.
- Crates sugeridos (verifica que sigan vigentes y mantenidos): `sysinfo`, `serde`, `serde_json`, `tokio`, `reqwest` (con rustls), `directories`, `tracing`, `thiserror`, `clap`, `sha2`, y el crate `windows` para las APIs de Windows.
- i18n en la interfaz con claves de traducción (es y en).

**Estructura**

```
SpeedIA/
├─ Cargo.toml                  # workspace
├─ crates/
│  ├─ speedia-core/            # hardware, GGUF, planner, tuner, perfiles, configuración
│  ├─ speedia-engine/          # descarga/descubrimiento de llama.cpp, detección de flags, ciclo de vida, driver de bench
│  ├─ speedia-platform/        # trait Platform + adaptadores windows/ linux/ macos/
│  └─ speedia-cli/             # CLI de desarrollo: detect, plan, bench, run
├─ src-tauri/                  # app Tauri: comandos, bandeja, ventana, servidor web local opcional
├─ ui/                         # React + TypeScript
├─ tests/fixtures/             # metadatos GGUF de ejemplo, falso llama-bench
├─ docs/
├─ .github/workflows/
└─ LICENSE, README.md, README.es.md, CONTRIBUTING.md, SECURITY.md, CHANGELOG.md
```

**Reglas de arquitectura**

- `speedia-core` es puro y testeable: sin código específico de un sistema operativo ni de la interfaz.
- Todo lo que dependa del sistema operativo vive detrás del trait `Platform` (plan de energía, prioridad, estado de batería, bandeja). Windows se implementa completo; Linux y macOS empiezan como implementaciones vacías que devuelven "no soportado".
- El motor se abstrae con un trait `Engine` (llama.cpp ahora, Ollama después).
- El catálogo de parámetros (sección 5.4) es la única fuente de verdad para la interfaz, el tuner y el generador de comandos.

---

## 4. Modelo de datos (JSON versionado)

Todos los archivos persistentes llevan `"schema": "speedia.<tipo>.v1"` para poder migrarlos.

- **HardwareFingerprint:** CPU (modelo, núcleos físicos y lógicos, instrucciones), RAM (total, velocidad y canales si se pueden obtener), GPUs (nombre, tipo integrada o dedicada, memoria, backend disponible), sistema operativo, estado de energía.
- **ModelInfo:** ruta, tamaño, hash rápido (tamaño + fecha + hash de los primeros MB), arquitectura, capas, dimensiones, cuantización, contexto máximo, si es MoE y número de expertos.
- **EngineConfig:** todos los parámetros del catálogo con sus valores.
- **Profile:** nombre, meta (rápido, contexto largo, ligero), `EngineConfig`, y opcionalmente el resultado de bench que lo respalda.
- **BenchResult:** configuración probada, tokens/s de lectura (pp) y de generación (tg), repeticiones, estado de energía, versión del motor.

### 4.1 Rutas de datos

Usa los directorios estándar del sistema (crate `directories`) para configuración, caché y logs. **Modo portable:** si existe un archivo `portable.flag` junto al ejecutable, todo se guarda en una carpeta `data/` a su lado.

---

## 5. Catálogo de parámetros

### 5.1 Parámetros iniciales (verifica cada flag contra `--help` del binario)

| Parámetro | Para qué sirve |
| --- | --- |
| Hilos (`-t`) | Núcleos que usa la generación |
| Capas en GPU (`-ngl`) | Cuántas capas van a la GPU |
| Contexto (`-c`) | Tamaño máximo de contexto |
| Batch y ubatch (`-b`, `-ub`) | Velocidad de lectura del prompt y memoria |
| Flash Attention (`-fa`) | Eficiencia de atención |
| Tipo de caché KV (`--cache-type-k`, `--cache-type-v`) | Ahorro de RAM en contextos largos |
| mmap y mlock (`--no-mmap`, `--mlock`) | Evitar que el modelo se pagine al disco |
| Reparto de expertos MoE (`--n-cpu-moe`, `--cpu-moe`, `-ot`) | Qué tensores van a CPU y cuáles a GPU |
| Host y puerto | Siempre `127.0.0.1` y un puerto fijo configurable |

### 5.2 Capa de compatibilidad de flags

llama.cpp cambia rápido. El motor debe **detectar en tiempo de ejecución** qué flags acepta la build instalada (leyendo `--help`) y qué versión es, y adaptar el comando. Si un flag no existe, se omite y se avisa en la interfaz. Nada de flags fijos en el código fuera del catálogo.

### 5.3 Parámetros que no se benchmarkean

mmap, mlock y el reparto MoE los decide el planificador de memoria (Etapa 1), no el bench.

### 5.4 Catálogo como datos

Define el catálogo en un solo archivo de datos (por ejemplo `param_catalog.json`) con, por parámetro: nombre interno, flag, tipo, rango, valor por defecto, nivel de riesgo (seguro, avanzado, puede reducir calidad) y descripción corta en es y en. La interfaz, el tuner y el generador de comandos leen de ahí.

---

## 6. Reglas técnicas transversales

Estas dos aplican a todas las etapas. Las especificaciones técnicas del resto (hardware, memoria, motor, autoajuste, telemetría, panel web) están en el archivo de la etapa que las usa.

### 6.4 Seguridad y reversibilidad del sistema

Cada cambio del sistema se modela como una acción con su inversa:

1. Antes de aplicar, escribe en un **journal** (`restore.json`) la acción de restauración (por ejemplo, el GUID del plan de energía original).
2. Aplica el cambio.
3. Al detener el motor o cerrar la app, ejecuta la restauración y borra la entrada.
4. **Al iniciar SpeedIA:** si el journal tiene entradas y el motor no está corriendo, restaura (cierre inesperado previo) y avisa al usuario.
5. Modo `dry-run` global para pruebas: registra lo que haría sin tocar el sistema.

**Windows**

- Plan de energía: lee el activo con `powercfg /getactivescheme`, guarda el GUID, cambia con `powercfg /setactive <GUID>`. El plan "Alto rendimiento" puede no existir en equipos modernos: en ese caso omite el cambio y avisa.
- Prioridad del proceso: `SetPriorityClass` sobre el proceso del motor, con `ABOVE_NORMAL` o `HIGH`. **Nunca** `REALTIME`.
- `mlock` puede fallar por permisos o límites de working set: continúa sin él y avisa.

### 6.8 Seguridad y privacidad

- Solo hay red para: consultar y descargar releases de llama.cpp, y descargar modelos **cuando el usuario lo pida**.
- Sin telemetría de uso ni envío de datos. Los modelos y resultados nunca salen del equipo.
- El servidor del motor y el panel web escuchan **solo en 127.0.0.1**.

---

## 7. Requisitos de experiencia de usuario

**Modo simple**

1. Elegir modelo.
2. Elegir meta: Rápido, Contexto largo o Ligero.
3. Pulsar **Optimizar**.

Resultado en lenguaje claro: "Tu equipo da ~N tokens/s con este modelo". Si hay un problema, advertencia útil con alternativa: "Este modelo no cabe bien; prueba una cuantización menor".

**Modo avanzado**

- Todos los parámetros editables, cada uno con explicación corta y su nivel de riesgo.
- Comando generado siempre visible y copiable.
- Comparación entre la configuración actual y la sugerida.

**Generales**

- Divulgación progresiva: lo avanzado no estorba al principiante.
- Accesibilidad básica: navegación por teclado, contraste suficiente, tamaños de texto legibles.
- i18n completo (es y en) con claves, sin textos fijos en componentes.
- Errores con causa y acción sugerida, nunca códigos crudos.
- Bandeja del sistema con: estado, perfil activo (cambio rápido), iniciar/detener, abrir panel.

---

## 8. Mapa de etapas

Cada etapa tiene su archivo en `docs/plan/`. Se ejecutan en orden, una por conversación.

| Etapa | Archivo | Objetivo |
| --- | --- | --- |
| 0 — Base del repositorio | `ETAPA_0_base.md` | esqueleto compilable y automatizado. |
| 1 — Hardware, GGUF y planificador de memoria | `ETAPA_1_hardware-planificador.md` | saber qué equipo es y si un modelo cabe. |
| 2 — Gestión del motor | `ETAPA_2_motor.md` | controlar llama.cpp desde SpeedIA. |
| 3 — Integración con Windows y seguridad | `ETAPA_3_windows-seguridad.md` | ajustes del sistema que siempre se revierten. |
| 4 — Parámetros, perfiles y MVP (release v0.1.0) | `ETAPA_4_perfiles-mvp.md` | producto usable de forma manual. |
| 5 — Autoajuste | `ETAPA_5_autoajuste.md` | que la app encuentre la mejor configuración sola. |
| 6 — Explorador de modelos y telemetría | `ETAPA_6_modelos-telemetria.md` | elegir mejor y ver qué pasa. |
| 7 — Experiencia, panel web y documentación (release v0.2.0) | `ETAPA_7_experiencia-panel.md` | pulir hasta que sea intuitiva y compartible. |
| 8 — Multiplataforma y Ollama | `ETAPA_8_multiplataforma-ollama.md` | ampliar el alcance. |
| 9 — Comunidad (posterior) | `ETAPA_9_comunidad.md` | compartir resultados entre equipos. |

---

## 9. Estrategia de pruebas

- **Unitarias** en `speedia-core`: planificador, lector GGUF, `build_command`, caché de resultados, journal de restauración.
- **Simuladores:** `Platform` simulado (para probar restauración y crash) y falso `llama-bench` y `llama-server` en `tests/fixtures/`.
- **Integración manual** con un modelo pequeño real, documentada paso a paso en `docs/manual-testing.md`.
- **No hacen falta modelos grandes en CI.**

---

## 10. CI y releases

- Workflow de CI: `fmt`, `clippy`, tests en Windows, Linux y macOS.
- Workflow de release al crear una etiqueta: compila, empaqueta, publica en GitHub con checksums SHA-256.
- Sin firma de código al principio: documentar en el README la advertencia de SmartScreen en Windows.
- `CHANGELOG.md` actualizado por etapa.

---

## 11. Definición de terminado (global)

Una etapa está terminada cuando:

1. Compila sin warnings relevantes y los tests pasan.
2. Los criterios de aceptación de la etapa se cumplen y se demostró cómo comprobarlos.
3. Ningún cambio del sistema queda sin mecanismo de restauración.
4. La documentación y el `CHANGELOG.md` reflejan lo hecho.
5. Se entregó el reporte de la sección 12.
6. `docs/plan/PROGRESO.md` está actualizado y los cambios están confirmados con commit.

---

## 12. Cierre de cada etapa

**Al terminar tu etapa, haz esto en orden:**

1. Verifica los criterios de aceptación de la etapa.
2. Actualiza `docs/plan/PROGRESO.md`: marca la etapa como completada y completa las secciones de la plantilla (cómo ejecutar y probar, verificaciones reales, decisiones tomadas, pendientes).
3. Haz commit (y push si hay remoto configurado).
4. Entrega el reporte al usuario y **detente**.

**Formato del reporte**

1. Qué se hizo (por tarea).
2. Cómo ejecutarlo y comprobarlo (comandos exactos).
3. Desviaciones del plan y por qué.
4. Cosas que verificaste y resultaron distintas a lo esperado (flags, APIs, nombres).
5. Preguntas abiertas o riesgos.
6. Confirmación de que se cumplen los criterios de aceptación, o qué falta.

**Riesgos conocidos a vigilar**

- Diversidad de hardware: no puedes probar todos los equipos; por eso el bench manda y las reglas fijas son mínimas.
- Cambios frecuentes en llama.cpp: fija una versión probada por release de SpeedIA y valida los flags en ejecución.
- Mediciones engañosas en laptops por calentamiento y modo de energía.
- Permisos en Windows: `mlock` y algunos planes de energía pueden fallar; siempre hay alternativa y aviso.
