# SpeedIA — Etapa 5: Autoajuste

> **Antes de empezar:** lee `docs/plan/00_CONTEXTO.md` (reglas, decisiones y arquitectura) y `docs/plan/PROGRESO.md` (estado actual). Ejecuta únicamente esta etapa y detente al terminar.


**Objetivo:** que la app encuentre la mejor configuración sola.

**Tareas**

- [ ] Driver de `llama-bench` (lanzar, parsear JSON, manejar errores y OOM).
- [ ] Búsqueda por pasos de 6.5 con calentamiento, repeticiones y mediana.
- [ ] Caché de resultados con la clave de 6.5.
- [ ] Generación automática de los tres perfiles a partir de las mediciones.
- [ ] Reporte final con alternativas estimadas.
- [ ] Interfaz: botón **Optimizar** con progreso, cancelación y reanudación.
- [ ] Un falso `llama-bench` en `tests/fixtures/` para probar sin modelos.

**Aceptación:** en el equipo del usuario, **Optimizar** termina dentro del presupuesto de tiempo, produce una configuración con mejor rendimiento medido que la heurística (o confirma que la heurística ya era la mejor) y repetirlo usa la caché.

---

## Especificaciones técnicas de esta etapa

### 6.5 Autotuner

Usa `llama-bench` del propio motor (verifica sus flags y su salida en JSON, p. ej. `-o json`). Mide por separado lectura del prompt (pp) y generación (tg).

**Estrategia: búsqueda por pasos (coordinate descent), no fuerza bruta**

1. **Baseline** con los valores heurísticos (6.6).
2. **Hilos:** candidatos desde la mitad de los núcleos físicos hasta los lógicos, en pasos de 2, máximo 6 candidatos. Menos hilos a veces rinden más en equipos limitados por ancho de banda.
3. **Capas en GPU** (solo si hay backend GPU): 0, la mitad de lo que cabe y el máximo que cabe según el planificador. Con OOM, retroceder y descartar.
4. **Batch y ubatch:** 128, 256, 512, 1024 (afecta sobre todo a pp).
5. **Flash Attention:** activado y desactivado.
6. **Caché KV:** f16 por defecto; q8_0 solo si hace falta para que quepa o si el usuario permite pérdida de calidad.

**Reglas de medición**

- Una corrida de calentamiento que se descarta, luego 3 repeticiones; se usa la **mediana**.
- Una mejora menor al 3 % se considera ruido: se conserva el valor anterior.
- En laptops (o con batería) usa pruebas más largas para ver el throttling y guarda el estado de energía con el resultado.
- Presupuesto de tiempo configurable (por defecto 10 minutos), con progreso, cancelación y reanudación.

**Objetivos por meta**

- **Rápido:** maximiza tg con pp aceptable.
- **Contexto largo:** maximiza el contexto que cabe con pp razonable.
- **Ligero:** limita hilos a cerca de la mitad, baja la prioridad y evita acaparar memoria.

**Caché de resultados:** clave = modelo (hash rápido) + cuantización + versión del motor + huella de hardware + estado de energía. Si hay resultado vigente, no se repite el bench.

**Reporte final:** configuración elegida, tokens/s medidos, y alternativas con estimación (p. ej. "con una cuantización menor, ~X tok/s").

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
