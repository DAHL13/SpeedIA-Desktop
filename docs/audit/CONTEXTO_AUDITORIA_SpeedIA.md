# SpeedIA — Contexto para auditoría (v2, tras la Etapa 8)

Documento para un auditor (humano o IA) que necesita entender qué es SpeedIA, qué hace y dónde están sus puntos sensibles antes de revisar el código. Sustituye a la versión anterior, que describía el proyecto antes de las etapas 6 a 8.

---

## 1. Cómo usar este documento

Este archivo describe el **diseño previsto y las invariantes** de SpeedIA. No describe necesariamente el estado exacto del código en el momento de la auditoría.

Tu trabajo como auditor es **contrastar este documento con el código real** y reportar:

- Cualquier cosa que el código haga y este documento no diga.
- Cualquier invariante (sección 7) que el código incumpla.
- Cualquier riesgo que este documento no haya considerado.

Si un hallazgo coincide con uno de auditorías anteriores (`docs/audit/AUDITORIA_pasada_1.md` a `_3.md`, `AUDITORIA_verificacion*.md`), cita su ID y añade solo lo nuevo.

---

## 2. Qué es SpeedIA

**SpeedIA (Local AI Tuner & Launcher)** es una aplicación de escritorio que detecta el hardware, mide el rendimiento real y configura el motor de inferencia local (llama.cpp, y desde la Etapa 8 también Ollama) para que cualquier modelo corra lo mejor posible en esa máquina. Vale tanto para un modelo pequeño en una laptop modesta como para uno grande en un equipo potente.

Tiene dos modos de uso, **Simple** (elegir modelo, Optimizar, Lanzar, con un asistente de primer uso) y **Avanzado** (todos los parámetros editables, con el comando generado siempre visible). Desde la Etapa 7 incluye un **panel web local opcional**, de funciones limitadas, accesible solo desde el propio equipo.

**Qué NO es:** no es un motor de inferencia (lanza y configura otros), no es un servicio en la nube, no envía telemetría de uso, no entrena ni modifica modelos y no es un cliente de chat.

---

## 3. Problema que resuelve y público

Ajustar a mano hilos, capas en GPU, contexto, caché KV, cuantización y planes de energía es lento y propenso a errores, y los valores óptimos cambian con cada modelo y cada equipo. El público va desde principiantes hasta avanzados, en equipos muy distintos. El proyecto se distribuirá como código abierto en GitHub, por lo que el código será leído y ejecutado por terceros.

**Resultados reales (informe de pruebas en `docs/pruebas/`).** En un Ryzen 5 7530U con gráficos integrados, SpeedIA no mejora un modelo denso de 3B (los valores por defecto de llama.cpp ya son óptimos) y mejora la generación de un MoE de ~20B entre un 7 % y un 21 % según la sesión, al evitar la descarga de capas a la GPU integrada. Una auditoría no debe suponer que la herramienta siempre acelera.

---

## 4. Cómo funciona (flujo de alto nivel)

1. **Detecta el hardware:** CPU, RAM, GPUs, estado de energía.
2. **Explora modelos:** escanea las carpetas elegidas por el usuario y lee solo los metadatos GGUF.
3. **Planifica la memoria:** decide si el modelo cabe y con qué contexto.
4. **Autoajuste (opcional):** busca por pasos con `llama-bench`, comparando contra los valores por defecto del motor; guarda el resultado en una caché (completo o parcial).
5. **Genera el comando o las variables de entorno** del motor elegido.
6. **Lanza el motor** como proceso hijo, solo en `127.0.0.1`.
7. **Aplica ajustes temporales del sistema** (plan de energía, prioridad) anotando antes cómo revertirlos.
8. **Monitorea** (CPU, RAM, tokens/s y, si el sistema lo permite, GPU y temperatura de la zona térmica).
9. **Revierte** los ajustes al detener el motor o cerrar la app.

---

## 5. Arquitectura

**Stack:** Tauri 2 con núcleo en Rust; interfaz en TypeScript, React y Vite. Windows es la plataforma probada; Linux y macOS existen desde la Etapa 8 (ver sección 10).

```
SpeedIA/
├─ crates/
│  ├─ speedia-core/      # hardware, GGUF, planificador, tuner, modelos, perfiles, telemetría (tipos y parsers)
│  ├─ speedia-engine/    # llama.cpp y Ollama: descubrimiento, descarga, flags, ciclo de vida, bench, muestreador de telemetría
│  ├─ speedia-platform/  # trait Platform + adaptadores windows/ linux/ macos/ (energía, prioridad, batería, sensores, bloqueo de instancia)
│  └─ speedia-cli/       # CLI de desarrollo y verificación
├─ src-tauri/            # app Tauri: ~57 comandos IPC, bandeja, ventana y panel web (src/web_panel/)
├─ ui/                   # React + TypeScript (capa de transporte en ui/src/api/: Tauri y HTTP)
└─ docs/                 # plan, auditorías, pruebas y documentación de usuario
```

**Decisiones de diseño relevantes**

- `speedia-core` es puro y testeable; lo dependiente del sistema operativo va detrás de `Platform`; los motores van detrás del trait `Engine`.
- Un **catálogo de parámetros** (`param_catalog.json`) es la fuente única de la interfaz, el tuner y el generador de comandos.
- Los flags de llama.cpp se **detectan en tiempo de ejecución** (`--help`).
- Los **archivos de estado** (caché de benchmarks, checkpoints, perfiles, ajustes, journal de restauración) llevan esquema versionado, límites de tamaño, escritura atómica y, desde la Fase 7, **protección de esquemas más nuevos** (no se mueven, borran ni sobrescriben).
- El **panel web** es una lista cerrada de rutas sobre `hyper`, con recursos de la interfaz incrustados en el binario.

**Procesos externos que SpeedIA lanza**

| Proceso | Para qué |
| --- | --- |
| `llama-server` y `llama-bench` | Servir el modelo y medir rendimiento |
| `ollama` / `ollama.exe` | Servir un modelo con Ollama (con variables de entorno `OLLAMA_*`) |
| `powercfg` (Windows) | Plan de energía |
| `powerprofilesctl` (Linux) | Perfil de energía, sin privilegios |
| `pmset`, `system_profiler` y `/bin/ps` (macOS) | Batería, hardware e identidad de procesos |

**Red:** descargas de releases de llama.cpp y de modelos solo cuando el usuario lo pide; un cliente loopback hacia el motor (`/health`, `/slots`, `/metrics`, `/api/*` de Ollama); y el **servidor entrante** del panel web (opcional, `127.0.0.1`).

**Archivos que lee y escribe:** modelos `.gguf` (solo metadatos), manifiestos locales de Ollama, archivos de estado propios, logs con rotación y el journal `restore.json`. Modo portable con `portable.flag`.

---

## 6. Superficie sensible

| Capacidad | Riesgo | Control previsto |
| --- | --- | --- |
| **Panel web local** (servidor HTTP/1.1 y SSE entrante) | Acceso desde páginas web (CSRF, DNS rebinding), desde otros equipos o por agotamiento de recursos | Desactivado por defecto; solo `127.0.0.1`; token de 32 bytes en memoria; cookie `HttpOnly; SameSite=Strict`; `Host` exacto, `Origin`, cabecera `X-SpeedIA-CSRF` y `Sec-Fetch-Site` validados **antes** de leer cuerpos; sin CORS; límites de conexiones, sesiones, cabeceras, cuerpo y tiempos; bloqueo tras 5 fallos por minuto |
| **Lista cerrada de operaciones web** | Que el panel exponga acciones peligrosas | 9 rutas: `/api/session`, `/api/status`, `/api/telemetry`, `/api/models`, `/api/profiles`, `/api/logs`, `/events` (lectura) y `/api/engine/start` y `/api/engine/stop` (acciones). Identificadores opacos; sin rutas locales en las respuestas |
| **Inicio del motor desde el navegador** | Saltarse validaciones del escritorio | Debe usar las mismas funciones (`launch_with_profile_for_state`, `SystemGuard`) y los mismos bloqueos que la ventana |
| **Integración con Ollama** | Ejecución de binarios arbitrarios, exposición en red, variables de entorno mal formadas | Host fijo `127.0.0.1`, `OLLAMA_NO_CLOUD=1`, binario validado como el de llama.cpp, cliente loopback acotado |
| **Contención de procesos en Unix** (`setpgid`, `prctl`, `kill(-pgid)`) | Código `unsafe`; matar un grupo ajeno por reutilización de PID; huérfanos tras `SIGKILL` | Grupo propio creado por SpeedIA, `waitid(WNOWAIT)` antes de cosechar; `PDEATHSIG` en Linux (hijo directo, no nietos como `ollama runner`); en **macOS** no existe `PDEATHSIG`, por lo que ante `SIGKILL`/crash el motor puede seguir vivo (Decisión D43) |
| **Cambios del sistema** (plan de energía, prioridad) | Dejar el equipo modificado si la app falla | Journal escrito antes de aplicar; restauración al detener, al cerrar y al reiniciar; si el journal no se puede leer o es de un esquema más nuevo, **no se aplican cambios** |
| **Descarga y ejecución de binarios** | Cadena de suministro | HTTPS, tamaño y SHA-256, hosts permitidos, aceptación explícita y separada; backend como única fuente de verdad |
| **Lectores de archivos no confiables** (GGUF, manifiestos de Ollama, perfiles JSON, archivos de estado) | Desbordes, DoS, inyección de parámetros | Límites de profundidad, tamaño y conteos; lista permitida de parámetros del catálogo |
| **Escáner de carpetas de modelos** | Enlaces simbólicos, rutas UNC, lecturas masivas | No sigue enlaces ni junctions, rechaza UNC, límites de profundidad y archivos, solo cabeceras |
| **Sensores** (PDH, `nvml.dll`, `libnvidia-ml.so.1`, sysfs, ACPI) | Carga de bibliotecas desde rutas inseguras | `nvml.dll` solo desde `System32`; `dlopen` con nombre fijo; todo es de mejor esfuerzo |
| **IPC de Tauri** (~57 comandos) | Que el frontend alcance más de lo necesario | Capacidades mínimas, CSP estricta, entradas acotadas, ninguna ruta libre del frontend |
| **Pipeline de release** (`ci.yml`, `release.yml` en 3 SO) | Inyección en el workflow, permisos excesivos, artefactos manipulados | Acciones fijadas por SHA, permisos mínimos por job, etiqueta por variable de entorno, sin sobrescritura, `sha256sum -c` antes de publicar |

---

## 7. Invariantes que el código debe cumplir

El auditor debe comprobar cada una e indicar si se cumple, se incumple o no se puede determinar.

**Invariantes originales (1 a 12)**

1. **Reversibilidad:** ningún cambio del sistema se aplica sin haber escrito antes su acción inversa en el journal.
2. **Restauración tras fallo:** si la app muere con un cambio activo, al reabrir se restaura el estado original y se avisa.
3. **Sin procesos huérfanos:** si SpeedIA se cierra o falla, el motor termina también (Job Object en Windows; en Linux `setpgid` + `PR_SET_PDEATHSIG` al hijo directo — no se hereda a nietos como `ollama runner`; **en macOS** no existe `PDEATHSIG`, por lo que si SpeedIA recibe `SIGKILL`/falla abruptamente el motor puede quedar vivo — limitación documentada por Decisión D43).
4. **Solo local:** el motor y el panel web escuchan únicamente en `127.0.0.1`.
5. **Sin telemetría:** no hay red salvo las descargas y los clientes loopback indicados.
6. **Sin ejecución no confirmada:** un binario descargado no se ejecuta sin aceptación explícita.
7. **Argumentos seguros:** ningún comando se construye concatenando texto para un shell.
8. **Entradas no confiables:** GGUF, perfiles importados, respuestas de red, manifiestos de Ollama y archivos de estado se validan antes de usarse.
9. **Prioridad acotada:** nunca `REALTIME`.
10. **Degradación segura:** si un detector falla, la app continúa con un valor "desconocido" y avisa; no hay `panic` ni estado a medias.
11. **Un motor activo a la vez.**
12. **Muestreo acotado:** la telemetría solo muestrea con el panel visible o el motor activo, y no hay sondeo en reposo.

**Invariantes nuevas (13 a 25)**

13. **Panel web desactivado por defecto**, solo se enlaza a `127.0.0.1` y **se niega a arrancar** con cualquier otra dirección.
14. **Lista cerrada:** el panel solo responde a las 9 rutas de la sección 6, con el método esperado. Ninguna operación de D22 (descargas, aceptación de binarios, rutas, importaciones, ajustes del sistema, borrados, autoajuste) es alcanzable.
15. **Toda petición** valida `Host` exacto (`127.0.0.1:<puerto>`); **todo `POST`** valida además `Origin`, `X-SpeedIA-CSRF` y `Content-Type` **antes** de leer el cuerpo.
16. **Token y sesión:** token de 32 bytes del generador del sistema, solo en memoria, nunca en logs, errores ni disco, comparado en tiempo constante; rotar o desactivar invalida todas las sesiones.
17. **Sin rutas locales** en ninguna respuesta del panel (identificadores opacos y redacción de rutas en los logs).
18. **Paridad con el escritorio:** iniciar el motor desde el panel pasa por las mismas validaciones, el mismo `SystemGuard` y los mismos bloqueos (por ejemplo, con el autoajuste en marcha) que desde la ventana.
19. **Límites del panel:** 8 conexiones, 4 clientes SSE, 16 sesiones, 8 KiB de cabeceras, 16 KiB de cuerpo, tiempos de espera y bloqueo temporal tras fallos repetidos.
20. **Esquemas más nuevos:** un archivo de estado de un esquema posterior nunca se mueve, borra ni sobrescribe; la app trabaja en memoria y avisa.
21. **Fail-safe del sistema:** si el journal de restauración no se puede leer o escribir con seguridad, **no se aplican cambios del sistema** y el motor sigue arrancando.
22. **Ollama:** solo se lanza en `127.0.0.1`, con `OLLAMA_NO_CLOUD=1`; la ruta del binario no la fija el frontend con texto libre.
23. **Contención Unix:** solo se envían señales al grupo de procesos creado por SpeedIA para ese motor; no se puede alcanzar un PID o grupo ajeno.
24. **Honestidad de las cifras:** toda velocidad mostrada indica si es medida, estimada o parcial, y frente a qué referencia se compara; la estimación no se muestra con GPU dedicada.
25. **Pipeline de release:** acciones fijadas por SHA, sin interpolar entradas en scripts, sin sobrescribir releases, y checksums verificados antes de publicar.
26. **Panel web y enlace de chat:** el panel web no lanza ni detiene un motor distinto del elegido, y el enlace de chat solo aparece con `llama.cpp` en marcha.

---

## 8. Qué conviene auditar con más atención (por prioridad)

1. **Panel web local:** autenticación, sesiones, CSRF, DNS rebinding, límites, SSE, parseo HTTP, recursos estáticos, redacción de rutas y paridad con el escritorio (invariantes 13 a 19).
2. **Ollama y plataformas Unix:** descubrimiento y ejecución del binario, variables de entorno, escáner de manifiestos, cliente loopback, código `unsafe`, parsers de `powerprofilesctl`, `pmset`, `system_profiler` y `ps` (invariantes 22 y 23).
3. **Restauración del sistema:** `restore.rs` y `safety.rs`, con los identificadores de energía de Linux y el comportamiento ante journals ilegibles o más nuevos (invariantes 1, 2, 20 y 21).
4. **Ciclo de vida de procesos y concurrencia** entre escritorio, panel web, autoajuste y bandeja.
5. **Pipeline de release en 3 sistemas** y los scripts de empaquetado.
6. **Lectores de archivos no confiables y el escáner de modelos.**
7. **Calidad de pruebas, accesibilidad y fidelidad de la documentación** (en especial `SECURITY.md` y `docs/WEB_PANEL.md` frente al código).
8. **Mantenibilidad:** archivos de miles de líneas (`tuner.rs` ~7 400, `lib.rs` de la app ~5 300, `main.rs` de la CLI ~4 100).

---

## 9. Fuera de alcance

- La seguridad y calidad interna de llama.cpp, Ollama, Tauri y los modelos.
- La calidad de las respuestas de los modelos.
- Un atacante con privilegios de administrador en el equipo.
- Funciones en la nube, cuentas y sincronización (no existen).

---

## 10. Limitaciones conocidas y decisiones deliberadas

- **Windows es la única plataforma ejecutada y probada a mano.** El soporte de **Linux y macOS** se escribió desde Windows y solo se ha compilado y probado de forma automática en el CI; el empaquetado real (AppImage, `.deb`, `.dmg`) y el comportamiento en máquinas reales **no están verificados** y debe tratarse como **experimental**. En macOS no se cambia el plan de energía (requeriría privilegios).
- **Sin firma de código:** Windows mostrará SmartScreen y macOS Gatekeeper.
- **Ollama** solo se probó en vivo en Windows.
- **Estimaciones de velocidad** orientativas, calibradas con un solo equipo; con GPU dedicada no se estiman.
- **GPU y temperatura** son de mejor esfuerzo; la temperatura mostrada es la de una **zona térmica del sistema**, no de CPU ni de GPU.
- **El panel web usa HTTP sin TLS** porque solo es accesible desde el propio equipo.
- **El repositorio de resultados por hardware** (compartir resultados entre usuarios) sigue pospuesto (Etapa 9).
- **La versión 0.2.0 está preparada en los manifiestos pero no se ha etiquetado ni publicado.**
- Las versiones `v0.1.0`, `v0.1.1` y `v0.1.2` ya publicadas contienen hallazgos corregidos después; ver el historial de auditoría.

---

## 11. Cómo compilar, ejecutar y probar

Requisitos (Windows): Rust estable con `%USERPROFILE%\.cargo\bin` en el `PATH`, Microsoft C++ Build Tools, Node.js y npm, y WebView2 Runtime.

```powershell
# Interfaz
cd ui; npm ci; npm run typecheck; npm run test; npm run build; cd ..

# Rust (requiere ui/dist antes de compilar)
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used
cargo test --workspace
cargo build --workspace
cargo deny check
cargo audit --no-fetch
```

- CLI de desarrollo: `cargo run -p speedia-cli -- <info|detect|plan|engine|run|bench|profile|models|telemetry|catalog|system>`.
- App de escritorio: `cd ui; npm run tauri dev`.
- Empaquetado Windows: `powershell -ExecutionPolicy Bypass -File scripts/package-windows.ps1`.

Para el detalle de versiones, verificaciones reales y decisiones, ver `docs/plan/PROGRESO.md`.

---

## 12. Estado actual del proyecto

- **Código a auditar:** rama `main` tras la Etapa 8. Commit exacto: [COMPLETAR: resultado de `git rev-parse HEAD`]
- **Versión:** `0.2.0` en los manifiestos, **sin etiquetar ni publicar**. Última publicada: `v0.1.2`.
- **Etapas completadas:** 0 a 8. Pendiente: 9 (comunidad, posterior).
- **Auditorías previas:** tres pasadas sobre el commit `5e36408` (43 hallazgos), dos verificaciones y las fases de corrección 4 a 8 (`docs/audit/`). La **Fase 8 (UX, D32–D37: `UX-01`..`UX-05`)** se aplicó tras la Etapa 8 antes de auditar las etapas 7 y 8 (enlace de chat según motor en marcha, guarda `llama.cpp` en el servidor del panel web, motivo `not_supported_by_ollama`, Ollama en el asistente con texto copiable, tarjetas/estimaciones por tamaño y recomendación determinista de tamaño sin modelos). Los hallazgos de severidad baja e informativa no corregidos están en `docs/audit/BACKLOG_AUDITORIA.md`.
- **Sin auditar todavía (alcance de esta auditoría):** todo lo añadido en las etapas 7 y 8: panel web local, asistente de primer uso y modo simple unificado, capa de transporte de la interfaz, glosario autogenerado, integración con Ollama, Linux y macOS, contención Unix, empaquetado y `release.yml` en tres sistemas.
- **Resultados de pruebas reportados por los agentes** (no verificados por el auditor): 289 tests de Rust y 54 de la interfaz; `clippy`, `cargo deny` y `cargo audit` limpios. Verificación independiente previa: la interfaz pasa 54 de 54 con `typecheck` limpio.
- **Limitaciones de las pruebas:**
  - Los tests de Windows (energía, DXGI, PDH, Job Object) no pueden ejecutarse en Linux o macOS.
  - El código de Linux y macOS solo se ha ejercitado en el CI.
  - El panel web se probó a mano con un solo navegador (Chromium) y con una batería de pruebas HTTP propia.
  - La aplicación de escritorio se probó a mano de forma limitada.
- **Pendientes conocidos:** capturas de pantalla del README (las aporta el usuario), el cambio de `tar` cuando exista `0.4.47`, una refactorización de los archivos muy grandes y la validación nativa de Linux y macOS.

Etapas del proyecto, para referencia: 0 base · 1 hardware, GGUF y planificador · 2 motor · 3 Windows y seguridad · 4 perfiles y MVP · 5 autoajuste · 6 modelos y telemetría · 7 experiencia y panel web · 8 multiplataforma y Ollama · 9 comunidad.

---

## 13. Glosario

- **llama.cpp, `llama-server`, `llama-bench`:** motor de inferencia, su servidor HTTP y su herramienta de medición.
- **Ollama:** otro motor local, gestionado por SpeedIA mediante variables de entorno `OLLAMA_*`.
- **GGUF:** formato de modelo de llama.cpp (metadatos y pesos).
- **Cuantización (Q4_K_M, MXFP4…):** compresión de los pesos para reducir memoria.
- **KV cache:** memoria del contexto; crece con su longitud.
- **MoE:** modelo que activa solo parte de sus parámetros por token.
- **pp / tg:** velocidad de lectura del prompt y de generación.
- **`-ngl`:** número de capas descargadas a la GPU.
- **Panel web local:** servidor HTTP opcional de SpeedIA para ver el estado y iniciar o detener el motor desde un navegador del mismo equipo.
- **SSE (Server-Sent Events):** flujo unidireccional de eventos que usa el panel para la telemetría en vivo.
- **ID opaco:** identificador derivado (`m_…`, `p_…`) con el que el panel designa modelos y perfiles sin revelar rutas.
- **CSRF / DNS rebinding:** ataques desde páginas web hacia servicios locales; se mitigan validando `Host`, `Origin` y una cabecera propia.
- **Journal de restauración (`restore.json`):** archivo donde se anota cómo deshacer cada cambio del sistema antes de aplicarlo.
- **Job Object / grupo de procesos:** mecanismos de Windows y Unix para que los procesos hijos terminen con el padre.
- **Esquema más nuevo:** archivo de estado creado por una versión posterior de SpeedIA; las versiones antiguas no deben tocarlo.

---

## 14. Documentos relacionados

- `docs/plan/00_CONTEXTO.md`, `docs/plan/ETAPA_N_*.md` y `docs/plan/PROGRESO.md`
- `docs/audit/` (auditorías, correcciones, estado y backlog)
- `docs/pruebas/REPORTE_PRUEBAS_SpeedIA.md`
- `docs/WEB_PANEL.md`, `SECURITY.md` y `docs/FAQ.md`

---

## 15. Prompt sugerido para el auditor

```
Eres un auditor de software y seguridad. Lee primero CONTEXTO_AUDITORIA_SpeedIA.md
para entender qué es SpeedIA, su arquitectura, su superficie sensible y las
invariantes que debe cumplir. Luego audita el código del repositorio, dentro del
alcance indicado en tu instrucción de pasada.

Para cada hallazgo entrega:
- Severidad (crítica, alta, media, baja o informativa)
- Archivo y línea
- Qué ocurre y evidencia
- Cómo explotarlo o en qué condiciones falla
- Recomendación concreta

Además: indica, invariante por invariante (sección 7), si se cumple, se incumple
o no se puede determinar; lista lo que el código hace y el documento no menciona;
y no inventes: si algo no lo puedes verificar en el código, dilo.
```
