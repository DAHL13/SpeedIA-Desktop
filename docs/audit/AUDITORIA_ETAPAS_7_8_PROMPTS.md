# SpeedIA — Auditoría de las etapas 7 y 8: prompts por pasada

Tres pasadas **de solo lectura** sobre el mismo commit. Se pueden lanzar a la vez en conversaciones distintas. Usa un modelo **diferente** al que escribió el código, con el agente dentro de la carpeta `SpeedIA`.

## Antes de empezar

1. Copia a `docs/audit/` el nuevo `CONTEXTO_AUDITORIA_SpeedIA.md` (sustituye al anterior) y este archivo.
2. Rellena en la sección 12 del contexto el commit (`git rev-parse HEAD`).
3. Confirma en git, sube y comprueba que el CI esté **en verde en los tres sistemas**. Las tres pasadas deben ver exactamente el mismo commit.
4. Los hallazgos se numeran con prefijos propios para no mezclarse con los anteriores: `H4-xx`, `H5-xx` y `H6-xx`.

---

## Pasada 4 — Panel web local

```
Lee docs/audit/CONTEXTO_AUDITORIA_SpeedIA.md completo y sigue el prompt de la sección 15.
Audita el commit <PEGA AQUÍ EL COMMIT>. Ya existen auditorías anteriores en docs/audit/
(AUDITORIA_pasada_1.md a _3.md y AUDITORIA_verificacion*.md): léelas para no repetirlas.
Si un hallazgo toca el mismo código, cita el ID y añade solo lo nuevo.

Esta es la pasada 4. Alcance: src-tauri/src/web_panel/ (mod.rs, server.rs, security.rs,
dto.rs, assets.rs), src-tauri/tests/web_panel_security.rs, la integración del panel en
src-tauri/src/lib.rs y tray.rs, ui/src/api/ (capa de transporte), WebPanelView.tsx y
WebPanelSettingsPanel.tsx, docs/WEB_PANEL.md y SECURITY.md.

Enfócate en:
- Autenticación y sesiones: ciclo de vida del token de handshake (¿es de un solo uso o
  reutilizable hasta rotar?, ¿caduca?), generación y almacenamiento de sesiones,
  expiración, fijación de sesión, límites de sesiones activas, atributos de la cookie.
- CSRF y DNS rebinding: comportamiento exacto de la validación de Host y Origin (mayúsculas,
  punto final, puerto, Origin: null, cabeceras duplicadas, HTTP/1.0, sin Host), y si hay
  alguna ruta o método que se procese antes de validarlas.
- Parseo HTTP y abuso de recursos: cuerpos fragmentados (chunked), pipelining, cabeceras
  gigantes, cliente lento, agotamiento de las 8 conexiones o de los 4 clientes SSE por parte
  de un proceso local o de una página web que dispare peticiones a 127.0.0.1, y limpieza de
  recursos al desconectarse o al desactivar el panel.
- Bloqueo por fallos: el contador de 5 fallos por minuto, ¿es global? ¿puede una página
  web ajena provocar el bloqueo del usuario legítimo enviando tokens erróneos?
- Lista cerrada: confirma una por una las 9 rutas y que ninguna operación de la decisión
  D22 sea alcanzable (descargas, aceptación de binarios, rutas, importaciones, ajustes del
  sistema, borrados, autoajuste), incluyendo variantes con barras, mayúsculas, codificación
  porcentual y HEAD.
- Recursos estáticos incrustados: recorrido de directorios y rutas codificadas.
- Identificadores opacos: derivación, colisiones, posibilidad de enumerar modelos o perfiles
  y expiración del registro.
- Redacción de rutas en logs y respuestas (redact_local_paths): busca casos que filtren
  rutas (Windows con espacios sin comillas, rutas Unix, relativas, UNC).
- Paridad con el escritorio: iniciar el motor desde el panel debe pasar por las mismas
  validaciones, SystemGuard y bloqueos (autoajuste en curso, motor ya en marcha, tipo de
  motor llama.cpp u Ollama). Revisa también que no se pueda cambiar de motor ni de perfil
  más allá de lo previsto, y los errores ante pánicos o locks envenenados.
- Telemetría y SSE: que no haya sondeo cuando no hay clientes y que las cargas útiles estén
  acotadas.
- Coherencia entre docs/WEB_PANEL.md y SECURITY.md y lo que el código realmente hace.

Fuera de alcance: lo que cubren las pasadas 5 y 6.

Evalúa invariante por invariante las que apliquen (4, 5, 12, 13 a 19). Numera los
hallazgos como H4-01, H4-02... No modifiques ningún archivo.
Guarda tu informe en docs/audit/AUDITORIA_pasada_4.md.
```

---

## Pasada 5 — Ollama, Linux y macOS

```
Lee docs/audit/CONTEXTO_AUDITORIA_SpeedIA.md completo y sigue el prompt de la sección 15.
Audita el commit <PEGA AQUÍ EL COMMIT>. Lee antes las auditorías anteriores de docs/audit/
y cita su ID si un hallazgo toca el mismo código.

Esta es la pasada 5. Alcance: crates/speedia-engine/src/ollama.rs y su prueba de integración,
tests/fixtures/fake_ollama.rs, crates/speedia-engine/src/{job_object,manager,discovery,
telemetry,traits}.rs en lo que cambió para Ollama y Unix, crates/speedia-platform/src/
{linux,macos,safety,mock,lib}.rs, crates/speedia-core/src/restore.rs, los seis comandos IPC
de Ollama en src-tauri/src/lib.rs, la parte de Ollama de la CLI y de la interfaz
(SimpleModePanel, EnginePanel, AdvancedParamsPanel).

Enfócate en:
- Código unsafe nuevo: setpgid, prctl(PR_SET_PDEATHSIG), kill(-pgid), dlopen de
  libnvidia-ml.so.1 y llamadas a libc. Comprobación de valores devueltos, condiciones de
  carrera entre fork/exec y prctl, y el riesgo de enviar señales a un PID o grupo ajeno por
  reutilización. ¿Puede SpeedIA matar procesos que no lanzó?
- Ollama: descubrimiento y ejecución del binario (¿qué rutas pueden llegar a ejecutarse?, ¿es
  igual de estricto que con llama-server?), pick_ollama_binary y los demás comandos IPC
  (validación, límites), construcción de las variables OLLAMA_* (inyección, valores con
  saltos de línea o separadores), puerto ocupado o un Ollama que ya estaba en marcha por
  otro usuario o proceso (¿SpeedIA lo adopta, lo detiene o lo descarga sin ser suyo?), el
  cliente loopback (límites de tamaño, tiempos, redirecciones) y el escáner offline de
  ~/.ollama/models/manifests (enlaces simbólicos, tamaños, JSON malicioso).
- Restauración del sistema: restore.rs con la lista permitida de perfiles de energía de
  Linux, la validación de entradas de otras plataformas, y safety.rs en Linux (qué pasa si
  powerprofilesctl falla, devuelve algo inesperado o no existe; estado Degraded).
- Parsers de powerprofilesctl, pmset, system_profiler y ps: entradas inesperadas, salidas
  enormes, locales distintos, tiempos de espera.
- Comportamiento sin permisos de administrador y sin sudo: confirma que no se invoque
  ningún comando elevado.
- Compilación condicional: código que solo existe bajo cfg de Windows, Linux o macOS y que
  pudiera quedar sin cubrir por el CI; avisos silenciados; diferencias de semántica entre
  plataformas en funciones comunes.
- Lo que no se puede verificar sin una máquina real (empaquetado, comportamiento de
  PDEATHSIG, sensores): indícalo como "no determinable" y propón cómo comprobarlo.

Fuera de alcance: lo que cubren las pasadas 4 y 6.

Evalúa invariante por invariante las que apliquen (1 a 3, 7 a 10, 20 a 23). Numera los
hallazgos como H5-01, H5-02... No modifiques ningún archivo.
Guarda tu informe en docs/audit/AUDITORIA_pasada_5.md.
```

---

## Pasada 6 — Interfaz, pipeline de release, documentación y regresiones

```
Lee docs/audit/CONTEXTO_AUDITORIA_SpeedIA.md completo y sigue el prompt de la sección 15.
Audita el commit <PEGA AQUÍ EL COMMIT>. Lee antes las auditorías anteriores de docs/audit/
y cita su ID si un hallazgo toca el mismo código.

Esta es la pasada 6. Alcance: .github/workflows/{ci,release}.yml, scripts/{package-windows.ps1,
package-linux.sh,package-macos.sh}, .gitattributes, src-tauri/tauri.conf.json y las
capacidades de Tauri, ui/src/ (FirstRunWizard, SimpleModePanel, ModelExplorerPanel,
TelemetryPanel, App.tsx, utilidades de localización y accesibilidad, pruebas), Cargo.toml,
Cargo.lock, deny.toml, THIRD_PARTY_LICENSES.txt, README.md, README.es.md, SECURITY.md,
CONTRIBUTING.md y docs/.

Enfócate en:
- Pipeline de release en tres sistemas: permisos por job, acciones fijadas por SHA,
  interpolación de entradas en scripts, confianza en artefactos que pasan entre jobs, fusión
  y verificación de checksums, qué ocurre si falla un solo sistema (¿se publica una release
  incompleta?), y que workflow_dispatch no permita publicar algo no previsto. Indica si
  existe una forma de ensayar el empaquetado sin publicar y, si no, recomiéndala.
- Scripts de empaquetado: inyección por nombres de archivo o variables, archivos
  temporales, permisos de lo que se empaqueta y qué se incluye en los artefactos.
- Asistente de primer uso: el paso de descarga del motor muestra y exige la aceptación
  explícita con el SHA-256; ningún camino lo salta; enlaces a la interfaz de chat
  (isSafeLoopbackEndpoint); manejo de entradas del usuario en la interfaz (XSS, rutas y
  nombres de modelos en el DOM).
- Dependencias: altas desde la auditoría anterior (cargo deny, cargo audit y npm audit se
  ejecutan en CI), licencias, avisos de terceros y el uso de axe-core.
- Documentación: contrasta cada afirmación de seguridad de README, SECURITY.md y
  docs/WEB_PANEL.md con el código; señala las que sobreprometan.
- Accesibilidad e i18n: huecos que las pruebas automáticas no detecten.
- Regresiones: comprueba que las invariantes originales 1 a 12 y las correcciones de las
  fases 1 a 7 (docs/audit/CORRECCIONES_ESTADO.md) siguen en pie tras las etapas 7 y 8.
- Mantenibilidad: archivos de miles de líneas y duplicación entre la CLI, la app y el panel.

Fuera de alcance: lo que cubren las pasadas 4 y 5.

Evalúa invariante por invariante las que apliquen (5, 6, 24, 25 y todas las originales para
comprobar regresiones). Numera los hallazgos como H6-01, H6-02... No modifiques ningún archivo.
Guarda tu informe en docs/audit/AUDITORIA_pasada_6.md.
```

---

## Después de las tres pasadas

1. Sube los tres informes. Los consolidaré con la verificación de lo que ya está corregido y prepararé las fases de corrección en el mismo formato de siempre.
2. **No etiquetes la `v0.2.0`** hasta cerrar los hallazgos críticos y altos.
3. Si algún informe dice "no determinable" en algo de Linux o macOS, hay que probarlo en una máquina real o en una máquina virtual antes de presentar ese soporte como estable.
