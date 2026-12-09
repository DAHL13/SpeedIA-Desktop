# SpeedIA — Etapa 3: Integración con Windows y seguridad

> **Antes de empezar:** lee `docs/plan/00_CONTEXTO.md` (reglas, decisiones y arquitectura) y `docs/plan/PROGRESO.md` (estado actual). Ejecuta únicamente esta etapa y detente al terminar.


**Objetivo:** ajustes del sistema que siempre se revierten.

**Tareas**

- [ ] Journal de restauración y flujo completo de 6.4, con modo `dry-run`.
- [ ] Plan de energía (guardar, cambiar, restaurar) y manejo de planes ausentes.
- [ ] Prioridad del proceso del motor.
- [ ] Recuperación al iniciar tras un cierre inesperado.
- [ ] Bandeja del sistema básica (estado, iniciar/detener, abrir ventana).
- [ ] Tests con `Platform` simulado que cubran: restauración normal, restauración tras crash simulado y plan ausente.

**Aceptación:** tras iniciar el motor, el plan cambia; al detenerlo vuelve al original; si se simula un crash, al reabrir SpeedIA el plan original se restaura y se avisa.

---

## Al terminar

1. Verifica los criterios de aceptación.
2. Actualiza `docs/plan/PROGRESO.md` (sección 12 del contexto).
3. Haz commit.
4. Entrega el reporte y detente. No empieces la siguiente etapa.
