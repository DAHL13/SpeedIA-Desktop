# SpeedIA — Etapa 7: Experiencia, panel web y documentación (release v0.2.0)

> **Antes de empezar:** lee `docs/plan/00_CONTEXTO.md` (reglas, decisiones y arquitectura) y `docs/plan/PROGRESO.md` (estado actual). Ejecuta únicamente esta etapa y detente al terminar.


**Objetivo:** pulir hasta que sea intuitiva y compartible.

**Tareas**

- [ ] Modo simple completo (sección 7) con mensajes en lenguaje claro y advertencias útiles.
- [ ] Panel web local con token y validaciones (6.9).
- [ ] Textos y tooltips completos en es y en.
- [ ] Revisión de accesibilidad básica.
- [ ] Documentación: instalación, primeros pasos, glosario de parámetros, preguntas frecuentes y cómo contribuir; capturas en el README.
- [ ] Release v0.2.0.

**Aceptación:** una persona nueva completa "elegir modelo → Optimizar → lanzar" sin ayuda; el panel web rechaza peticiones sin token o con `Host` u `Origin` inválidos.

---

## Especificaciones técnicas de esta etapa

### 6.9 Panel web local

- Desactivado por defecto; se activa desde ajustes.
- Escucha solo en `127.0.0.1`, con token aleatorio en la URL y validación de las cabeceras `Host` y `Origin` (protege contra páginas web maliciosas y DNS rebinding). Sin CORS abierto.
- Sirve la misma interfaz que la ventana de escritorio.

---

## Al terminar

1. Verifica los criterios de aceptación.
2. Actualiza `docs/plan/PROGRESO.md` (sección 12 del contexto).
3. Haz commit.
4. Entrega el reporte y detente. No empieces la siguiente etapa.
