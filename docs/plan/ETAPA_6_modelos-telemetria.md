# SpeedIA — Etapa 6: Explorador de modelos y telemetría

> **Antes de empezar:** lee `docs/plan/00_CONTEXTO.md` (reglas, decisiones y arquitectura) y `docs/plan/PROGRESO.md` (estado actual). Ejecuta únicamente esta etapa y detente al terminar.


**Objetivo:** elegir mejor y ver qué pasa.

**Tareas**

- [ ] Explorador de modelos: escanear carpetas, mostrar tamaño, cuantización, denso o MoE, y si cabe.
- [ ] Estimación de rendimiento orientativa (ancho de banda de memoria ÷ tamaño del modelo) que se reemplaza por lo medido cuando existe un bench.
- [ ] Telemetría completa (6.7) con muestreo solo cuando corresponde.
- [ ] Pantalla de telemetría y mini indicador en la bandeja.

**Aceptación:** el explorador lista los modelos de una carpeta con datos correctos; la telemetría muestra RAM, CPU y tokens/s, y GPU y temperatura donde estén disponibles; en reposo el consumo propio de SpeedIA es mínimo.

---

## Especificaciones técnicas de esta etapa

### 6.7 Telemetría

- Estado del motor, RAM propia y del motor, CPU: con `sysinfo`.
- Tokens por segundo: desde las métricas del servidor (verifica endpoints como `/metrics`, que puede requerir un flag al arrancar) o desde los tiempos que devuelven las respuestas.
- GPU y temperatura: **mejor esfuerzo** y detrás de `Platform` (NVML para NVIDIA y fuentes del sistema para el resto). Si no están disponibles, la interfaz lo dice ("no disponible en este equipo"), no los oculta ni falla.
- **Muestreo solo con el panel visible o el motor activo,** a intervalos de 1–2 segundos. En reposo, sin sondeo.

---

## Al terminar

1. Verifica los criterios de aceptación.
2. Actualiza `docs/plan/PROGRESO.md` (sección 12 del contexto).
3. Haz commit.
4. Entrega el reporte y detente. No empieces la siguiente etapa.
