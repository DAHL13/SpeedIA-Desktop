# SpeedIA — Fase 8: experiencia de primer uso (llama.cpp y Ollama), antes de la auditoría

> **Antes de empezar:** lee `docs/audit/CORRECCIONES_00_REGLAS.md` (reglas y decisiones), `docs/audit/CORRECCIONES_ESTADO.md`, `docs/plan/00_CONTEXTO.md`, `docs/plan/PROGRESO.md` y `docs/audit/CONTEXTO_AUDITORIA_SpeedIA.md`. Ejecuta únicamente esta fase.

Esta fase va **antes** de las pasadas de auditoría de las etapas 7 y 8, para que sus cambios queden auditados. Público objetivo principal: personas que nunca han corrido un modelo local. Se aplican las reglas generales: verificar cada problema en el código, cambio mínimo, una prueba que falle antes y pase después, un commit por ítem con su ID (`fix(ui): UX-01 ...`) y actualizar el estado después de cada uno.

## 1. Evidencia (revisada en el código; vuelve a comprobarla)

| # | Observación |
| --- | --- |
| E1 | `SimpleModePanel.tsx` y `WebPanelView.tsx` muestran "Abrir interfaz de chat" sin mirar qué motor está en marcha. Con Ollama, la raíz del servidor solo responde un texto de estado, no un chat. |
| E2 | `speedia-engine/src/ollama.rs` marca sus parámetros omitidos con `UnsupportedByBuild`, cuyo texto culpa a "la versión instalada de llama.cpp". |
| E3 | `FirstRunWizard.tsx` no menciona Ollama: el paso del motor solo ofrece llama.cpp. |
| E4 | En modo Ollama, las tarjetas de perfil siguen mostrando hilos y capas en GPU, que no aplican. Con cero modelos solo aparece "No se encontraron modelos GGUF", sin orientación. |
| E5 | `launch_with_profile_for_state` (usada también por el panel web) no consulta `active_engine_kind`: con Ollama elegido, iniciar desde el panel lanzaría llama.cpp. La respuesta de estado del panel no indica el tipo de motor. |

## 2. Decisiones de producto

| # | Tema | Decisión |
| --- | --- | --- |
| D32 | Enlace de chat | Se muestra solo si el motor **en marcha** (no la preferencia) es llama.cpp. Con Ollama se muestra "Copiar URL de la API" y una nota para chatear con `ollama run <modelo>`, incluyendo `OLLAMA_HOST=127.0.0.1:<puerto>` cuando el puerto no sea el habitual. **No** se crea una vista de chat propia. |
| D33 | Parámetros que Ollama no admite | Motivo propio (`not_supported_by_ollama`) con texto que no culpe a llama.cpp ni a la instalación del usuario. |
| D34 | Panel web y motores | El panel solo inicia llama.cpp. Si la preferencia es Ollama o hay un Ollama en marcha, el inicio queda deshabilitado y el servidor lo **rechaza** con un mensaje claro. El panel nunca cambia de motor ni detiene Ollama por su cuenta para lanzar otro. |
| D35 | Asistente | El paso del motor ofrece elegir entre llama.cpp y Ollama con una explicación de dos líneas cada uno. Si Ollama no está instalado, se muestra cómo obtenerlo como **texto con botón de copiar**; SpeedIA no lo descarga ni abre el navegador. |
| D36 | Tarjetas y memoria con Ollama | Solo se muestran los ajustes que aplican. El indicador de si cabe se basa en el tamaño del archivo del modelo y se etiqueta como **estimación por tamaño**. Si no se puede saber, se dice "no se puede saber", nunca "cabe". |
| D37 | Usuario sin modelos | La orientación sale de una función determinista del núcleo basada en el hardware y en las reglas del planificador: un rango de tamaño de archivo recomendado y una explicación sencilla de qué es la cuantización. Sin nombres de modelos concretos, sin enlaces y sin conexiones de red. |

## 3. Hallazgos a corregir

| Orden | ID | Severidad | Problema |
| :---: | --- | --- | --- |
| 1 | `UX-01` | Media | El enlace de chat aparece con Ollama (ventana y panel web) |
| 2 | `UX-05` | Media | El panel web puede lanzar un motor distinto del elegido |
| 3 | `UX-02` | Baja | Los avisos de Ollama culpan a llama.cpp |
| 4 | `UX-03` | Media | El asistente no ofrece Ollama |
| 5 | `UX-04` | Media | Tarjetas confusas con Ollama y ninguna orientación sin modelos |

## 4. Instrucciones por ítem

### `UX-01`

Aplica D32 en `SimpleModePanel.tsx`, `WebPanelView.tsx` y cualquier otro lugar que muestre el enlace (búscalos). Usa el tipo de motor del **estado en ejecución** (`engine_kind` del snapshot). El panel web no lo recibe hoy: añade el campo a su respuesta de estado (solo el tipo, sin rutas ni datos nuevos). Comprueba que el texto copiado sea la URL de loopback ya validada.

**Prueba:** con un motor Ollama en marcha no existe el enlace y sí el botón de copiar (ventana y panel web); con llama.cpp el enlace sigue; si la preferencia es Ollama pero corre llama.cpp, manda lo que está en marcha.

### `UX-05`

Aplica D34. Verifica primero qué ocurre hoy al iniciar desde el panel con Ollama elegido, y con un Ollama en marcha (¿se detiene?, ¿quedan dos motores?). La comprobación debe estar en el **servidor**, no solo en la interfaz.

**Prueba:** en `web_panel_security.rs`, un `POST /api/engine/start` autenticado y válido, con preferencia Ollama o con Ollama en marcha, se rechaza sin lanzar ni detener nada; con llama.cpp funciona igual que antes.

### `UX-02`

Aplica D33: nueva variante del motivo, textos en `es` y `en`, y uso en `ollama.rs`. Revisa que la CLI también la muestre bien.

**Prueba:** la vista previa de un Ollama con parámetros exclusivos de llama.cpp usa el nuevo motivo y ningún texto resultante menciona "versión instalada de llama.cpp".

### `UX-03`

Aplica D35 reutilizando los comandos existentes (`set_engine_kind`, `get_ollama_status`, `pick_ollama_binary`). No añadas comandos IPC que acepten rutas del frontend. El paso de llama.cpp mantiene sin cambios la descarga con SHA-256 visible y **aceptación explícita**. Con Ollama, el paso 3 muestra los modelos locales de Ollama en lugar de exigir una carpeta GGUF.

**Prueba:** recorrido completo del asistente por cada motor; Ollama instalado, no instalado y sin modelos; el camino de llama.cpp sigue exigiendo la aceptación. Accesibilidad (axe) y paridad `es`/`en`.

### `UX-04`

1. Aplica D36 en las tarjetas de perfil y en el selector de modelos de Ollama.
2. Aplica D37: función pura en `speedia-core` (por ejemplo, `recommend_model_size(hardware)`) que reutilice las fórmulas del planificador (reserva del sistema, caché KV, memoria disponible). Con GPU dedicada considera VRAM y RAM; no muestres velocidades estimadas en ese caso. Muéstrala en el estado vacío del explorador, en el asistente y en el modo simple.
3. Indica que es orientativa y que la memoria disponible cambia según los programas abiertos.

**Prueba:** equipos de ejemplo (8 GiB sin GPU dedicada, 32 GiB con gráficos integrados, 64 GiB con GPU dedicada de 8 GiB) dan rangos coherentes con el planificador; un modelo dentro del rango recomendado no resulta "no cabe" en el planificador; con datos desconocidos no se inventa un rango.

## 5. Fuera de alcance

Vista de chat propia, descarga de modelos o de Ollama, enlaces a catálogos web, nuevas conexiones de red y la modularización de archivos grandes (`tuner.rs`, `lib.rs`, `main.rs`, `App.tsx`), que queda para después de publicar la `v0.2.0`.

## 6. Criterios de aceptación

- Una persona con Ollama instalado completa el asistente, lanza un modelo y sabe cómo chatear, sin ver botones que no funcionan ni mensajes sobre llama.cpp.
- Una persona sin ningún modelo recibe una orientación de tamaño acorde a su equipo, sin salir de la app.
- El panel web nunca lanza un motor distinto del elegido.
- La batería completa pasa: `cargo fmt`, `clippy -D warnings` (incluido `-D clippy::unwrap_used` en producción), `cargo test --workspace`, `cargo deny check`, `cargo audit`, y en `ui/`: `typecheck`, `test`, `build` y `npm audit`.

## 7. Al terminar

1. Añade una sección **"Fase 8 (UX)"** a `docs/audit/CORRECCIONES_ESTADO.md` con una fila por ítem.
2. Actualiza `docs/plan/PROGRESO.md`, `CHANGELOG.md` (dentro de `0.2.0`, aún sin publicar), `docs/GETTING_STARTED.md`, `docs/FAQ.md` y `docs/WEB_PANEL.md`.
3. Actualiza `docs/audit/CONTEXTO_AUDITORIA_SpeedIA.md`: menciona esta fase en la sección 12 y añade en la sección 7 la invariante **26**: "El panel web no lanza ni detiene un motor distinto del elegido, y el enlace de chat solo aparece con llama.cpp en marcha".
4. Haz commit, entrega el reporte (formato de `CORRECCIONES_00_REGLAS.md`, sección 4) y **detente**. No hagas push, no crees etiquetas y no empieces la Etapa 9.

## 8. Prompt de arranque

```
Lee docs/audit/CORRECCIONES_00_REGLAS.md, docs/audit/CORRECCIONES_ESTADO.md,
docs/plan/00_CONTEXTO.md, docs/plan/PROGRESO.md, docs/audit/CONTEXTO_AUDITORIA_SpeedIA.md
y docs/audit/CORRECCIONES_FASE_8_ux.md.
Ejecuta únicamente la Fase 8 siguiendo las reglas generales. Aplica las decisiones
D32 a D37. No modularices archivos ni empieces la Etapa 9.
Al terminar: actualiza los documentos que indica la sección 7, haz commit,
entrégame el reporte y detente.
```
