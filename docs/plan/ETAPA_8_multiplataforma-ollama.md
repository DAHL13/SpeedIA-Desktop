# SpeedIA — Etapa 8: Multiplataforma y Ollama

> **Antes de empezar:** lee `docs/plan/00_CONTEXTO.md` (reglas, decisiones y arquitectura) y `docs/plan/PROGRESO.md` (estado actual). Ejecuta únicamente esta etapa y detente al terminar.


**Objetivo:** ampliar el alcance.

**Tareas**

- [ ] Implementar `Platform` para Linux y macOS (energía, prioridad, batería, bandeja) donde sea posible.
- [ ] Builds y releases para Linux y macOS.
- [ ] Soporte de Ollama detrás del trait `Engine`, configurado con variables de entorno.

**Aceptación:** la app arranca y lanza un modelo en Linux y macOS; Ollama se puede elegir como motor.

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
