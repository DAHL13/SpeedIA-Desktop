# SpeedIA — Etapa 0: Base del repositorio

> **Antes de empezar:** lee `docs/plan/00_CONTEXTO.md` (reglas, decisiones y arquitectura) y `docs/plan/PROGRESO.md` (estado actual). Ejecuta únicamente esta etapa y detente al terminar.


**Objetivo:** esqueleto compilable y automatizado.

**Tareas**

- [ ] Crear el workspace de Rust y la estructura de la sección 3.
- [ ] Scaffold de Tauri 2 con la interfaz React + TypeScript + Vite.
- [ ] Definir el trait `Platform` con la implementación de Windows (stubs) y las de Linux y macOS que devuelven "no soportado".
- [ ] Definir el trait `Engine`.
- [ ] Configurar i18n (es/en) con un par de claves de ejemplo.
- [ ] CI en GitHub Actions: formato, lint (`clippy`) y tests; compilación en Windows y comprobación en Linux y macOS.
- [ ] Archivos del repositorio: licencia MIT, README (en) y README.es, CONTRIBUTING, SECURITY, plantillas de issues, `.gitignore`.

**Aceptación:** `cargo build`, `cargo test` y la app Tauri arrancan en Windows; el CI pasa en verde.

---

## Al terminar

1. Verifica los criterios de aceptación.
2. Actualiza `docs/plan/PROGRESO.md` (sección 12 del contexto).
3. Haz commit.
4. Entrega el reporte y detente. No empieces la siguiente etapa.
