# SpeedIA — Etapa 7: Experiencia, panel web y documentación (release v0.2.0)

> **Antes de empezar:** lee `docs/plan/00_CONTEXTO.md` (reglas, decisiones y arquitectura), `docs/plan/PROGRESO.md` (estado actual) y `docs/audit/CORRECCIONES_00_REGLAS.md` (las lecciones de seguridad de la auditoría aplican a todo código nuevo, y esta etapa añade la superficie más sensible del proyecto). Ejecuta únicamente esta etapa y detente al terminar.

**Objetivo:** pulir hasta que sea intuitiva y compartible, y añadir un panel web local seguro.

Esta versión sustituye a la anterior y está anclada al código de la versión posterior a la Fase 7 de correcciones.

---

## 1. Punto de partida (lo que ya existe)

Verifica cada punto en el código antes de apoyarte en él.

| Área | Qué hay hoy |
| --- | --- |
| Servidor HTTP propio | **No existe.** La app solo usa `reqwest` como cliente. No hay `axum`, `hyper` directo ni `tiny_http` como dependencias propias. |
| Transporte de la interfaz | La UI habla con el núcleo **solo por IPC de Tauri** (`invoke` y eventos). No hay capa de transporte intercambiable. |
| Comandos IPC | Unos 45, entre ellos `start_engine`, `stop_engine`, `download_llama_release`, `accept_managed_engine`, `add_model_folder`, `import_profile_json`, `update_system_safety_settings`. **Muchos son peligrosos si se exponen por red** (descargas, aceptación de binarios, rutas, importaciones, ajustes del sistema). |
| Capacidades de Tauri | Mínimas: `core:event:allow-listen` y `allow-unlisten`. Los diálogos de archivos se ejecutan en Rust. |
| Eventos | `engine://status`, `system://safety-updated`, `state://quarantined`, `telemetry://sample` y los del autoajuste. |
| Interfaz | `SimpleModePanel`, `AdvancedParamsPanel`, `EnginePanel`, `TunerPanel`, `ModelExplorerPanel`, `TelemetryPanel`, `SystemSafetyPanel`, `DirectoryPermissionsBanner`. i18n español e inglés con prueba de paridad; utilidades `localize.ts` y `a11y.ts`. |
| Plugins | `tauri-plugin-dialog` (usado en Rust) y `tauri-plugin-single-instance`. |
| Estado | Archivos de estado con esquema versionado, límites de tamaño, escritura atómica y, desde la Fase 7, protección de esquemas más nuevos (`inspect_state_file_schema`, `ensure_writable_schema`). |
| Documentación | `README.md` y `README.es.md`, `CONTRIBUTING.md`, `SECURITY.md`, `THIRD_PARTY_LICENSES.txt`, `CHANGELOG.md`, `docs/manual-testing.md`. Sin capturas de pantalla. |

---

## 2. Decisiones de producto y de seguridad (no reabrir)

| # | Tema | Decisión |
| --- | --- | --- |
| D21 | Alcance del panel web (v1) | **Lista cerrada de operaciones.** Lectura: estado del motor, telemetría, lista de modelos (nombre, tamaño, cuantización, rendimiento; **sin rutas completas**), perfiles, últimas líneas del log. Acciones: **iniciar** un perfil sobre un modelo y **detener** el motor. Nada más. |
| D22 | Lo que el panel web **nunca** expone | Descarga o aceptación de binarios, rutas personalizadas, añadir o quitar carpetas de modelos, importar o exportar perfiles, ajustes del sistema (plan de energía, prioridad, `dry-run`), guardar o borrar perfiles, iniciar o cancelar el autoajuste, borrar caché o checkpoints y cualquier comando que reciba una ruta. Estas funciones solo existen en la ventana de escritorio. |
| D23 | Identificadores | Las acciones del panel usan **identificadores opacos** de modelo y de perfil obtenidos de la lista, nunca rutas ni nombres de archivo. |
| D24 | Dirección y puerto | Solo `127.0.0.1` (no `localhost` ni `::1`, coherente con D3). Si la configuración pide cualquier otra dirección, el panel **se niega a arrancar**. Puerto aleatorio por defecto o fijo configurable, mostrado en la app. |
| D25 | Token y sesión | Token de 32 bytes del generador criptográfico del sistema, nuevo en cada activación, **nunca guardado en disco ni escrito en logs**, comparación en tiempo constante. El primer acceso `GET /?t=<token>` valida el token, entrega una **cookie `HttpOnly; SameSite=Strict; Path=/`** y redirige a `/` sin el token en la URL. Las rutas de la API exigen esa cookie. |
| D26 | Protección contra CSRF y DNS rebinding | Toda petición valida `Host` (debe ser exactamente `127.0.0.1:<puerto>`). Las que cambian estado (`POST`) validan además `Origin` idéntico al propio, la cabecera personalizada `X-SpeedIA-CSRF` con un valor por sesión y, si el navegador la envía, `Sec-Fetch-Site: same-origin`. **Sin cabeceras CORS.** Respuestas con `Cache-Control: no-store`. |
| D27 | Abuso | Máximo 8 conexiones simultáneas, límites de tamaño de línea, cabeceras y cuerpo (por ejemplo, 8 KiB y 16 KiB), tiempos de espera de lectura y escritura, y bloqueo temporal tras 5 intentos fallidos de autenticación por minuto. |
| D28 | Contenido servido | Solo los recursos de la interfaz **incrustados** en el binario. Sin acceso al sistema de archivos ni rutas dinámicas. Misma política CSP estricta que la app. |
| D29 | Activación | **Desactivado por defecto.** Se activa desde ajustes de la ventana de escritorio, que muestra la URL con el token, un botón para copiarla y otro para **rotar el token** (cierra las sesiones). Al cerrar SpeedIA o desactivar el panel, el servidor se detiene. |
| D30 | Sin TLS | El panel usa HTTP sobre loopback. Documenta en `SECURITY.md` por qué no se usa TLS (solo es accesible desde el propio equipo) y que no debe exponerse a la red con proxies. |
| D31 | Capturas del README | El agente deja los **marcadores y rutas** (`docs/img/...`) y la lista de capturas necesarias. Las imágenes las aporta el usuario; no se inventan. |

---

## 3. Tareas

### 3.1 Modo simple completo

Meta: que una persona nueva complete **elegir modelo → Optimizar → lanzar** sin ayuda.

- [ ] **Asistente de primer uso** (3 pasos, se puede omitir y reabrir): (1) hardware detectado en lenguaje claro; (2) motor: descargar con la aceptación explícita y el SHA-256 visibles, o indicar uno propio; (3) carpeta de modelos con el diálogo nativo.
- [ ] **Pantalla única del modo simple** que reúna `ModelExplorerPanel`, meta (Rápido, Contexto largo o Ligero) y el botón **Optimizar**, con progreso, cancelación y reanudación visibles, y al terminar un resultado en lenguaje claro (por ejemplo, "tu equipo da ~13.5 tokens/s con este modelo", diciendo si es medido o estimado y frente a qué se compara).
- [ ] **Advertencias útiles con alternativa** ("este modelo no cabe bien; prueba una cuantización menor"), aprovechando el planificador. Cada código de aviso del núcleo debe tener un texto claro en `localize.ts`, sin códigos crudos ni mensajes en inglés dentro de la versión en español.
- [ ] **Botón Lanzar** que usa el perfil afinado y muestra el comando generado, con un enlace a la interfaz de chat del servidor.
- [ ] **Estados vacíos y de error** con causa y acción sugerida (sin motor, sin modelos, sin permisos de carpeta, motor ya en ejecución).

### 3.2 Panel web local

- [ ] **Servidor HTTP** (módulo nuevo, por ejemplo `src-tauri/src/web_panel/`):
  - Elige una dependencia **mínima y auditada** (verifica cuál es la mantenida y compatible con `cargo audit` y `cargo deny`); regístrala en `THIRD_PARTY_LICENSES.txt`. Justifica la elección en `PROGRESO.md`.
  - Rutas con **lista cerrada** (D21): las de lectura (`GET`) y las dos acciones (`POST`). Cualquier otra ruta o método devuelve `404` o `405`.
  - Valida `Host`, `Origin`, cookie, cabecera de CSRF y `Sec-Fetch-Site` según D25 y D26, **antes** de leer cuerpos.
  - Límites y tiempos de D27; cierre ordenado al desactivar.
  - Cada operación llama a las funciones de núcleo existentes, **no** a los comandos IPC de Tauri, y con entradas validadas contra identificadores opacos (D23).
- [ ] **Eventos en tiempo real** por Server-Sent Events (`GET /events`) con carga útil acotada y solo mientras haya un cliente autenticado; sin sondeo si no hay clientes (coherente con D16).
- [ ] **Capa de transporte en la interfaz** (`ui/src/api/`): una interfaz común con una implementación para Tauri (`invoke` y eventos) y otra para HTTP (`fetch` y SSE). En modo web, la interfaz oculta las funciones de D22 y muestra solo lo permitido; **la ocultación no es la protección**: el servidor las rechaza igualmente.
- [ ] **Interfaz de ajustes** en la ventana de escritorio: activar o desactivar, puerto, URL con token, copiar, rotar token, y un aviso claro de seguridad.
- [ ] **Estado persistente:** solo la preferencia de activación y el puerto, en el archivo de estado existente con el tratamiento de esquema, límites y escritura atómica; el token no se guarda.

### 3.3 Textos, tooltips y accesibilidad

- [ ] Todos los parámetros del catálogo con descripción corta en `es` y `en`, visible como tooltip y en el glosario; una prueba que falle si falta alguna.
- [ ] Prueba que detecte **textos fijos** en los componentes (cadenas literales visibles que no pasen por i18n) y la paridad de claves `es`/`en`.
- [ ] Revisión de accesibilidad: navegación completa por teclado, foco visible y gestionado en diálogos, etiquetas para lectores de pantalla (gráficas con alternativa textual), contraste AA, respeto de `prefers-reduced-motion`, `html[lang]` coherente con el idioma elegido. Añade pruebas automáticas de accesibilidad a los componentes principales (por ejemplo, con `vitest-axe`).

### 3.4 Documentación y release

- [ ] `README.md` y `README.es.md`: qué es, para quién, instalación (instalador, MSI y portable), primeros pasos con las 3 acciones del modo simple, qué mide y qué no, advertencia de SmartScreen, y la tabla de resultados reales de `docs/pruebas/` presentada con honestidad (incluidos los modelos donde SpeedIA **no** mejora).
- [ ] `docs/GETTING_STARTED.md`, `docs/PARAMETERS.md` (glosario **generado desde `param_catalog.json`**, no escrito a mano), `docs/FAQ.md` (incluye ahorro de energía y su efecto en las mediciones, "¿por qué no mejora mi modelo?", caché parcial y `--resume`) y `docs/WEB_PANEL.md`.
- [ ] Marcadores y lista de capturas necesarias (D31).
- [ ] `SECURITY.md` con el modelo de amenazas del panel web (D30) y cómo reportar vulnerabilidades; `CONTRIBUTING.md` actualizado.
- [ ] **Preparar la release v0.2.0 sin publicarla:** versión en todos los manifiestos, `CHANGELOG.md`, verificación de que el workflow valida la etiqueta, batería completa y `scripts/package-windows.ps1` en local. No crear etiquetas ni hacer `push`.

### 3.5 Calidad y seguridad (aplicar las lecciones de la auditoría)

- [ ] Pruebas del servidor con un cliente HTTP real contra un puerto efímero. Deben fallar antes y pasar después:
  - Sin cookie, con cookie inválida o con token rotado: `401/403`.
  - `Host` distinto de `127.0.0.1:<puerto>` (simulando DNS rebinding), `Origin` ajeno y falta de `X-SpeedIA-CSRF` en un `POST`: rechazados **sin ejecutar nada**.
  - Rutas fuera de la lista cerrada, métodos no permitidos y cualquier intento de pasar rutas de archivos: rechazados.
  - Cuerpos y cabeceras sobredimensionados, cliente lento y exceso de conexiones: límites aplicados.
  - Dirección de enlace distinta de `127.0.0.1`: el servidor se niega a arrancar.
  - Token rotado invalida las sesiones; el token no aparece en logs ni en errores.
  - Recursos estáticos: sin recorrido de directorios (`..`, rutas codificadas, barras invertidas).
- [ ] Sin `unwrap` ni indexado que pueda fallar en código de producción; aritmética comprobada; todo archivo de estado nuevo con tope de tamaño, validación, escritura atómica y protección de esquemas más nuevos.
- [ ] Todo texto nuevo con claves en `es` y `en`.

---

## 4. Criterios de aceptación

- Una persona nueva completa "elegir modelo → Optimizar → lanzar" con el asistente y el modo simple, sin ayuda ni abrir el modo avanzado.
- El panel web, desactivado por defecto, solo arranca en `127.0.0.1`, rechaza (sin ejecutar nada) toda petición sin sesión válida, con `Host` u `Origin` inválidos o sin la cabecera de CSRF, y **no tiene ninguna ruta** de las listadas en D22.
- Rotar el token cierra todas las sesiones; desactivar el panel detiene el servidor.
- El glosario de parámetros se genera del catálogo y las pruebas de paridad de idiomas, textos fijos y accesibilidad pasan.
- `README.md`, `README.es.md` y la documentación nueva están completos, con marcadores de capturas.
- La release `v0.2.0` queda preparada, sin etiquetar ni subir.
- La batería completa pasa: `cargo fmt`, `clippy -D warnings` (incluido `-D clippy::unwrap_used` en código de producción), `cargo test --workspace`, `cargo audit`, `cargo deny check`, y en `ui/`: `typecheck`, `test`, `build` y `npm audit`.

---

## 5. Al terminar

1. Verifica los criterios de aceptación.
2. Actualiza `docs/plan/PROGRESO.md`: estado de la etapa, cómo probarla, la dependencia HTTP elegida y por qué, las decisiones tomadas y las **verificaciones reales** (por ejemplo, qué navegador se usó para probar el panel).
3. Haz commit.
4. Entrega el reporte y **detente**. No empieces la Etapa 8. La siguiente auditoría se hará sobre esta etapa.
