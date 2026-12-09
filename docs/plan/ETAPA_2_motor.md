# SpeedIA — Etapa 2: Gestión del motor

> **Antes de empezar:** lee `docs/plan/00_CONTEXTO.md` (reglas, decisiones y arquitectura) y `docs/plan/PROGRESO.md` (estado actual). Ejecuta únicamente esta etapa y detente al terminar.


**Objetivo:** controlar llama.cpp desde SpeedIA.

**Tareas**

- [ ] Descubrimiento y descarga de llama.cpp (6.3) con elección de backend y verificación.
- [ ] Detección de versión y de flags soportados (5.2).
- [ ] `build_command` puro, con tests.
- [ ] Ciclo de vida: iniciar, detener, reiniciar, salud; Job Object en Windows; captura de logs.
- [ ] Un modelo activo a la vez y descarga por inactividad.
- [ ] Interfaz: selector de motor, botón iniciar/detener, estado y logs.

**Aceptación:** con un modelo pequeño real se inicia el servidor, responde a una petición en `127.0.0.1`, se detiene limpiamente y, si se mata SpeedIA a la fuerza, el motor también muere.

---

## Especificaciones técnicas de esta etapa

### 6.3 Gestión del motor (llama.cpp)

- **Descubrimiento:** (a) ruta que indique el usuario, (b) build propia descargada por SpeedIA.
- **Descarga:** consulta la API de releases de `ggml-org/llama.cpp` en tiempo de ejecución y elige el asset según sistema operativo, arquitectura y backend (CPU, Vulkan, CUDA, etc.). **No codifiques nombres de assets:** pueden cambiar. Verifica HTTPS, tamaño y checksum si el release lo publica. Nunca ejecutes un binario descargado sin que el usuario lo haya aceptado.
- **Ciclo de vida:** iniciar, detener, reiniciar, comprobar salud. Para la salud usa el endpoint de health del servidor (verifica la ruta). Reinicio automático opcional con límite de intentos.
- **Un modelo activo a la vez,** con descarga por inactividad configurable.
- **Procesos hijos:** en Windows, asígnalos a un **Job Object** con kill-on-close para que `llama-server` muera si SpeedIA se cierra o falla.
- **Logs:** captura stdout y stderr del motor a un archivo con rotación y muéstralos en la interfaz.
- **Comando generado:** la función `build_command(config) -> Vec<String>` es pura y testeable; la interfaz muestra y permite copiar el comando.

---

## Al terminar

1. Verifica los criterios de aceptación.
2. Actualiza `docs/plan/PROGRESO.md` (sección 12 del contexto).
3. Haz commit.
4. Entrega el reporte y detente. No empieces la siguiente etapa.
