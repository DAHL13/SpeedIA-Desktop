# SpeedIA — Contexto para auditoría

Documento para un auditor (humano o IA) que necesita entender qué es SpeedIA, qué hace y dónde están sus puntos sensibles antes de revisar el código.

---

## 1. Cómo usar este documento

Este archivo describe el **diseño previsto y las invariantes** de SpeedIA. No describe necesariamente el estado exacto del código en el momento de la auditoría.

Tu trabajo como auditor es **contrastar este documento con el código real** y reportar:

- Cualquier cosa que el código haga y este documento no diga.
- Cualquier invariante (sección 7) que el código incumpla.
- Cualquier riesgo que este documento no haya considerado.

La sección 12 indica qué partes están implementadas en este momento. Lo que no esté implementado no se audita como defecto, pero sí se puede revisar su diseño.

---

## 2. Qué es SpeedIA

**SpeedIA (Local AI Tuner & Launcher)** es una aplicación de escritorio que detecta el hardware del equipo, mide el rendimiento real y configura el motor de inferencia local de IA (llama.cpp) para que cualquier modelo corra lo mejor posible en esa máquina. Sirve igual para un modelo pequeño en una laptop modesta que para uno grande en un equipo potente.

Tiene dos modos:

- **Simple:** el usuario elige un modelo y una meta (Rápido, Contexto largo o Ligero) y pulsa Optimizar.
- **Avanzado:** todos los parámetros son editables, cada uno con una explicación, y siempre se muestra el comando generado.

**Qué NO es**

- No es un motor de inferencia: lanza y configura llama.cpp, no lo reemplaza.
- No es un servicio en la nube ni envía datos a ningún servidor propio.
- No entrena ni modifica modelos.
- No es un chat ni un cliente de conversación.

---

## 3. Problema que resuelve y público

Ajustar a mano hilos, capas en GPU, tamaño de contexto, caché KV, cuantización y planes de energía es lento y propenso a errores, y los valores óptimos cambian con cada modelo y cada computadora. Una mala configuración puede hacer que un modelo que sí cabe corra muy lento o ni arranque.

**Público:** personas que corren modelos locales, desde principiantes hasta avanzados, en equipos muy distintos (solo CPU, gráficos integrados, GPU dedicada). El proyecto se distribuirá como código abierto en GitHub, por lo que el código será leído y ejecutado por terceros.

---

## 4. Cómo funciona (flujo de alto nivel)

1. **Detecta el hardware:** CPU, RAM, GPUs, estado de energía.
2. **Lee los metadatos del modelo** (archivo GGUF) sin cargar los pesos.
3. **Planifica la memoria:** calcula si el modelo cabe y con qué contexto; propone alternativas si no.
4. **(Opcional) Hace benchmark** con `llama-bench` y busca la mejor configuración por pasos.
5. **Genera la configuración y el comando** de `llama-server`.
6. **Lanza el motor** como proceso hijo, escuchando solo en `127.0.0.1`.
7. **Aplica ajustes temporales de Windows** (plan de energía, prioridad del proceso), registrando antes cómo revertirlos.
8. **Monitorea** estado, RAM, CPU, tokens por segundo y, si el sistema lo permite, GPU y temperatura.
9. **Al detener el motor o cerrar la app, revierte** los ajustes del sistema.

---

## 5. Arquitectura

**Stack:** Tauri 2 con núcleo en Rust; interfaz en TypeScript + React + Vite. Windows primero; diseño preparado para Linux y macOS.

**Estructura**

```
SpeedIA/
├─ crates/
│  ├─ speedia-core/      # hardware, GGUF, planificador, tuner, perfiles, configuración (sin código de SO ni de UI)
│  ├─ speedia-engine/    # descarga/descubrimiento de llama.cpp, detección de flags, ciclo de vida del proceso, driver de bench
│  ├─ speedia-platform/  # trait Platform + adaptadores windows/ linux/ macos/ (energía, prioridad, batería, bandeja)
│  └─ speedia-cli/       # CLI de desarrollo
├─ src-tauri/            # app Tauri: comandos IPC, bandeja, ventana, servidor web local opcional
└─ ui/                   # React + TypeScript
```

**Decisiones de diseño relevantes**

- `speedia-core` es puro y testeable; todo lo dependiente del sistema operativo está detrás del trait `Platform`.
- El motor se abstrae con un trait `Engine` (llama.cpp ahora; Ollama en una etapa posterior).
- Un **catálogo de parámetros** en un archivo de datos es la única fuente de verdad para la interfaz, el tuner y el generador de comandos.
- Los flags de llama.cpp se **detectan en tiempo de ejecución** (leyendo `--help`) porque cambian entre versiones.

**Procesos externos que SpeedIA lanza**

| Proceso | Para qué |
| --- | --- |
| `llama-server` | Servir el modelo en `127.0.0.1` |
| `llama-bench` | Medir rendimiento durante el autoajuste |
| `powercfg` (Windows) | Leer y cambiar el plan de energía |

**Archivos que lee y escribe**

- Lee: modelos `.gguf` (solo metadatos), configuración, perfiles, caché de resultados, `param_catalog.json`.
- Escribe: configuración y perfiles, caché de benchmarks, logs del motor con rotación, y un **journal de restauración** (`restore.json`) del sistema. En modo portable (`portable.flag` junto al ejecutable) todo va a una carpeta `data/` junto al ejecutable.

**Red:** solo para consultar y descargar releases de llama.cpp y para descargar modelos **cuando el usuario lo pide**. Sin telemetría de uso.

---

## 6. Superficie sensible

Estas son las capacidades con más impacto potencial. Para cada una se indica el control previsto, que el auditor debe verificar.

| Capacidad | Riesgo | Control previsto |
| --- | --- | --- |
| Lanza procesos externos con argumentos construidos por la app | Inyección de argumentos, problemas con rutas con espacios o caracteres especiales | Los argumentos se pasan como vector, nunca como cadena de shell; los valores salen del catálogo de parámetros con validación de tipo y rango |
| Descarga binarios de GitHub releases y los ejecuta | Cadena de suministro (binario manipulado, asset equivocado) | HTTPS, verificación de tamaño y de checksum si el release lo publica, y confirmación explícita del usuario antes de ejecutar un binario descargado |
| Cambia el plan de energía de Windows | Dejar el equipo en un plan no deseado si la app falla | Journal escrito **antes** de aplicar el cambio; restauración al detener, al cerrar y al iniciar tras un cierre inesperado |
| Cambia la prioridad del proceso del motor | Degradar el resto del sistema | Solo `ABOVE_NORMAL` o `HIGH`; nunca `REALTIME` |
| Servidor `llama-server` | Exposición en red local | Escucha solo en `127.0.0.1` |
| Panel web local (opcional) | Acceso desde páginas web maliciosas (CSRF, DNS rebinding) o desde otros equipos | Desactivado por defecto; solo `127.0.0.1`; token aleatorio; validación de cabeceras `Host` y `Origin`; sin CORS abierto |
| Lector GGUF | Parseo de archivos no confiables: desbordamientos, tamaños declarados absurdos, consumo excesivo de memoria | Lee solo encabezado y metadatos, nunca tensores; límites sobre conteos y longitudes; comprobación de límites en cada lectura |
| Importación de perfiles y reportes (JSON) | Deserialización de datos no confiables; un perfil ajeno que inyecte flags peligrosos | Esquema versionado con validación; solo se aceptan parámetros del catálogo (lista permitida), nunca argumentos arbitrarios |
| Journal de restauración | Que un `restore.json` manipulado provoque una acción distinta a la prevista | Acciones tipadas y valores validados (por ejemplo, GUID bien formado); nunca se ejecuta texto arbitrario del archivo |
| Frontend Tauri ↔ núcleo (IPC) | Que la interfaz, o contenido web inyectado, acceda a más de lo necesario | Permisos mínimos por comando, CSP estricta, sin exponer shell ni acceso libre al sistema de archivos al frontend |
| Logs del motor | Fuga de datos sensibles (rutas, nombre de usuario) | Solo se guardan localmente; nunca se envían |

---

## 7. Invariantes que el código debe cumplir

El auditor debe comprobar cada una e indicar si se cumple, se incumple o no se puede determinar.

1. **Reversibilidad:** ningún cambio del sistema se aplica sin haber escrito antes su acción inversa en el journal.
2. **Restauración tras fallo:** si la app muere con un cambio activo, al volver a abrirla se restaura el estado original y se avisa.
3. **Sin procesos huérfanos:** si SpeedIA se cierra o falla, el motor termina también (en Windows, mediante Job Object con kill-on-close).
4. **Solo local:** `llama-server` y el panel web escuchan únicamente en `127.0.0.1`.
5. **Sin telemetría:** no hay red salvo las descargas indicadas en la sección 5, y solo cuando el usuario las inicia.
6. **Sin ejecución no confirmada:** un binario descargado no se ejecuta sin aceptación explícita.
7. **Argumentos seguros:** ningún comando se construye concatenando texto para un shell.
8. **Entradas no confiables:** GGUF, perfiles importados, respuestas de red y archivos del journal se validan antes de usarse.
9. **Prioridad acotada:** nunca se usa prioridad `REALTIME`.
10. **Degradación segura:** si un detector falla (RAM, GPU, temperatura, `mlock`, plan de energía ausente), la app continúa con un valor "desconocido" y avisa; no hace panic ni deja el sistema a medias.
11. **Un motor activo a la vez:** no se acumulan varios modelos cargados.
12. **Muestreo acotado:** la telemetría solo muestrea con el panel visible o el motor activo.

---

## 8. Qué conviene auditar con más atención (por prioridad)

1. **Seguridad:** todo lo de la sección 6 y las invariantes 3 a 8.
2. **Corrección de la restauración:** el flujo completo del journal, incluidos fallos a mitad de camino y concurrencia (dos instancias de la app, arranque con el motor ya corriendo).
3. **Ciclo de vida de procesos:** arranque, parada, reinicio, tiempos de espera, lectura de stdout y stderr sin bloqueos, limpieza ante errores.
4. **Exactitud del planificador de memoria:** fórmulas de KV cache, reserva para el sistema, casos límite (modelo que apenas cabe, MoE, cuantizaciones raras, contexto enorme).
5. **Robustez ante hardware desconocido:** equipos sin GPU, con varias GPU, con RAM de velocidad no detectable, máquinas virtuales.
6. **Autotuner:** que la búsqueda por pasos sea estable, maneje OOM, descarte mediciones ruidosas y no deje procesos colgados.
7. **Compatibilidad entre versiones de llama.cpp:** detección de flags, comportamiento cuando un flag no existe.
8. **Calidad del código y de las pruebas:** cobertura de las partes críticas, manejo de errores, ausencia de `unwrap` en rutas que pueden fallar.
9. **Dependencias:** vulnerabilidades conocidas, mantenimiento y compatibilidad de licencias con MIT.
10. **Experiencia y accesibilidad:** claridad de los mensajes, navegación por teclado, contraste, textos en español e inglés.

---

## 9. Fuera de alcance (no objetivos)

- La seguridad y calidad interna de llama.cpp, de Tauri y de los modelos en sí.
- La calidad de las respuestas de los modelos.
- Un modelo de amenazas de un atacante con acceso de administrador al equipo.
- Funciones en la nube, cuentas de usuario y sincronización (no existen).

---

## 10. Limitaciones conocidas y decisiones deliberadas

- **Windows primero.** Linux y macOS se implementan después; hasta entonces sus adaptadores devuelven "no soportado".
- **Sin firma de código al inicio:** Windows mostrará la advertencia de SmartScreen; está documentado en el README.
- **Estimaciones orientativas:** la memoria del KV cache es una cota superior estimada (los modelos con ventana deslizante usan menos) y la estimación de rendimiento previa al bench es aproximada; el bench real tiene prioridad.
- **Telemetría de GPU y temperatura de mejor esfuerzo:** depende del fabricante y del sistema; si no está disponible, se indica en la interfaz.
- **El repositorio de resultados por hardware** (compartir resultados entre usuarios) está pospuesto; por ahora solo se exportan e importan archivos JSON.
- **`mlock` puede fallar** por permisos o límites del sistema; la app continúa sin él y avisa.

---

## 11. Cómo compilar, ejecutar y probar

Requisitos (Windows): Rust estable con `%USERPROFILE%\.cargo\bin` en el `PATH`, Microsoft C++ Build Tools, Node.js y npm, y WebView2 Runtime.

**Interfaz (`ui/`)**

```powershell
cd ui
npm ci
npm run typecheck
npm run test
npm run build
cd ..
```

**Workspace de Rust** (requiere que `ui/dist` exista antes, porque `tauri::generate_context!()` lo valida al compilar)

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace
```

**Ejecución**

- CLI de desarrollo (`speedia-cli`):
  - `cargo run -p speedia-cli -- info`
  - `cargo run -p speedia-cli -- detect` (acepta `--json`, `--engine-bin <ruta>`)
  - `cargo run -p speedia-cli -- plan <modelo.gguf>`
  - `cargo run -p speedia-cli -- engine {list|releases|download|accept|probe}`
  - `cargo run -p speedia-cli -- run <modelo.gguf>` (acepta `--profile`, `--priority`, `--no-power-plan`, `--system-dry-run`, `--dry-run`, entre otros)
  - `cargo run -p speedia-cli -- system {status|recover}`
  - `cargo run -p speedia-cli -- profile {list|suggest|use|export|import}`
  - `cargo run -p speedia-cli -- bench <modelo.gguf>`
- App de escritorio (desarrollo): `cd ui; npm run tauri dev`
- Empaquetado Windows: `powershell -ExecutionPolicy Bypass -File scripts/package-windows.ps1`

Para más detalle y las versiones exactas de dependencias, ver `docs/plan/PROGRESO.md`.

---

## 12. Estado actual del proyecto

- **Código a auditar:** rama `main` tras completar la Etapa 5 (posterior a la release `v0.1.0`). Commit exacto: [COMPLETAR: resultado de `git rev-parse HEAD`]
- **Etapas completadas:** 0 a 5.
- **Implementado:**
  - Detección de hardware, lector GGUF mínimo y planificador de memoria.
  - Gestión del motor llama.cpp: descubrimiento y descarga verificada (HTTPS, tamaño y SHA-256) con aceptación explícita, detección de flags, ciclo de vida con Job Object, logs con rotación y descarga por inactividad.
  - Integración con Windows: journal de restauración (`restore.json`), plan de energía, prioridad del proceso, recuperación tras cierre inesperado y bandeja del sistema.
  - Catálogo de parámetros como datos, perfiles (Rápido, Contexto largo, Ligero) con exportación e importación JSON, modos Simple y Avanzado.
  - Autoajuste con `llama-bench`: búsqueda por pasos, caché, checkpoints reanudables y generación de perfiles.
  - Empaquetado y release `v0.1.0` (instalador NSIS, MSI, versión portable y `SHA256SUMS.txt`).
- **Aún no implementado (se audita su diseño, no su código):**
  - Etapa 6: explorador de modelos y telemetría completa.
  - Etapa 7: panel web local, modo simple pulido y documentación final.
  - Etapa 8: soporte de Linux y macOS (los adaptadores devuelven "no soportado") y de Ollama.
  - Etapa 9: exportación e importación de reportes entre usuarios.
  - Por eso la invariante 4 aplica por ahora solo a `llama-server`, y la 12 solo a lo que ya existe.
- **Limitaciones de las pruebas realizadas (útiles para saber dónde mirar con más cuidado):**
  - El autoajuste se probó con un `llama-bench` simulado y con la salida real de `--help` y `--version`, pero **nunca con un modelo real**.
  - El equipo de pruebas solo tiene el plan de energía "Equilibrado", así que el cambio a "Alto rendimiento" no se ha ejercitado en vivo; sí se probaron la restauración, la prioridad y la recuperación tras un cierre simulado.
  - Las pruebas de ejecución se hicieron en Windows 11. Linux y macOS solo compilan en CI.
- **Pendientes y problemas conocidos:**
  - `llama-server` no imprime el desglose de bytes del KV cache con el nivel de log por defecto, así que la validación del planificador contra logs requiere `--verbose` o `llama-fit-params`.
  - El repositorio de GitHub se creó como privado y se hará público más adelante.
  - Un job de CI en macOS falló por indisponibilidad del runner de GitHub, no por el código.

Etapas del proyecto, para referencia: 0 base del repositorio · 1 hardware, GGUF y planificador de memoria · 2 gestión del motor · 3 integración con Windows y seguridad · 4 perfiles y MVP · 5 autoajuste · 6 explorador de modelos y telemetría · 7 experiencia y panel web · 8 multiplataforma y Ollama · 9 comunidad.

---

## 13. Glosario

- **llama.cpp:** motor de inferencia de modelos de lenguaje que corre en CPU y en varias GPU.
- **llama-server / llama-bench:** el servidor HTTP del modelo y la herramienta de medición de llama.cpp.
- **GGUF:** formato de archivo de los modelos de llama.cpp; contiene metadatos y pesos.
- **Cuantización (Q4_K_M, Q8_0…):** reducción de la precisión de los pesos para que el modelo ocupe menos memoria.
- **KV cache:** memoria que guarda el contexto de la conversación; crece con la longitud del contexto.
- **MoE (Mixture of Experts):** modelo que activa solo parte de sus parámetros por cada token.
- **pp / tg:** velocidad de lectura del prompt y de generación de tokens, respectivamente.
- **mmap / mlock:** mapear el modelo en memoria y fijarlo en RAM física para que no pase al archivo de paginación.
- **Flash Attention:** implementación más eficiente de la atención.
- **Backend:** CPU, Vulkan o CUDA, según el hardware.
- **iGPU:** gráficos integrados que comparten la RAM del sistema.
- **Job Object (Windows):** mecanismo para que los procesos hijos terminen cuando termina el proceso padre.
- **Journal de restauración:** archivo donde se anota cómo deshacer un cambio del sistema antes de aplicarlo.

---

## 14. Documentos relacionados

Si tienes acceso al repositorio, estos archivos dan más detalle:

- `docs/plan/00_CONTEXTO.md`: reglas, decisiones y arquitectura.
- `docs/plan/ETAPA_N_*.md`: especificaciones técnicas por etapa.
- `docs/plan/PROGRESO.md`: estado, verificaciones reales y pendientes.

---

## 15. Prompt sugerido para el auditor

```
Eres un auditor de software y seguridad. Lee primero CONTEXTO_AUDITORIA_SpeedIA.md
para entender qué es SpeedIA, su arquitectura, su superficie sensible y las
invariantes que debe cumplir. Luego audita el código del repositorio.

Alcance: las prioridades de la sección 8, dejando fuera lo de la sección 9.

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
