# SpeedIA — Etapa 4: Parámetros, perfiles y MVP (release v0.1.0)

> **Antes de empezar:** lee `docs/plan/00_CONTEXTO.md` (reglas, decisiones y arquitectura) y `docs/plan/PROGRESO.md` (estado actual). Ejecuta únicamente esta etapa y detente al terminar.


**Objetivo:** producto usable de forma manual.

**Tareas**

- [ ] Catálogo de parámetros como datos (5.4) y pantalla de modo avanzado generada desde él.
- [ ] Heurísticas iniciales (6.6) y tres perfiles fijos: Rápido, Contexto largo y Ligero.
- [ ] Guardar, cargar, exportar e importar perfiles en JSON.
- [ ] Cambio de perfil desde la bandeja.
- [ ] Modo simple provisional: elegir modelo y perfil, y lanzar.
- [ ] Empaquetado: ejecutable portable y instalador para Windows.
- [ ] Release en GitHub con notas y checksums (v0.1.0).

**Aceptación:** una persona sin conocimientos previos instala SpeedIA, elige un modelo, lanza con un perfil y el comando generado coincide con lo mostrado.

---

## Especificaciones técnicas de esta etapa

### 6.6 Valores heurísticos iniciales (punto de partida sin bench)

- Hilos = núcleos físicos (en laptop con batería, uno o dos menos).
- Contexto = el menor entre el máximo del modelo, el que cabe según el planificador y 8192.
- Capas en GPU según el planificador.
- Flash Attention activado si la build lo soporta.
- `--no-mmap` y `--mlock` solo si el modelo cabe con holgura en RAM.

Son un punto de partida; el bench manda.

---

## Al terminar

1. Verifica los criterios de aceptación.
2. Actualiza `docs/plan/PROGRESO.md` (sección 12 del contexto).
3. Haz commit.
4. Entrega el reporte y detente. No empieces la siguiente etapa.
