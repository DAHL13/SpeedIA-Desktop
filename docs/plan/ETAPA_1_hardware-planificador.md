# SpeedIA — Etapa 1: Hardware, GGUF y planificador de memoria

> **Antes de empezar:** lee `docs/plan/00_CONTEXTO.md` (reglas, decisiones y arquitectura) y `docs/plan/PROGRESO.md` (estado actual). Ejecuta únicamente esta etapa y detente al terminar.


**Objetivo:** saber qué equipo es y si un modelo cabe.

**Tareas**

- [ ] Detección de hardware (6.1) con `HardwareFingerprint` serializable.
- [ ] Lector GGUF mínimo (6.2) con tests sobre fixtures.
- [ ] Planificador de memoria con las fórmulas de 6.2 y tests con casos conocidos (modelo pequeño, modelo grande que no cabe, MoE).
- [ ] CLI: `speedia-cli detect` y `speedia-cli plan <modelo.gguf>`.
- [ ] Pantalla mínima en la interfaz que muestre el hardware detectado y el resultado del planificador al elegir un modelo.

**Aceptación:** `detect` muestra datos correctos en el equipo del usuario; `plan` devuelve cabe/no cabe, contexto máximo y alternativas; tests del planificador y del lector GGUF pasan.

---

## Especificaciones técnicas de esta etapa

### 6.1 Detección de hardware

- CPU y RAM con `sysinfo`: núcleos físicos y lógicos, RAM total y **RAM disponible** (no solo total).
- Velocidad y canales de RAM: en Windows, vía WMI (`Win32_PhysicalMemory`); si no está disponible, queda como "desconocido" sin fallar.
- GPUs: usa el propio motor como fuente de verdad (el listado de dispositivos de llama.cpp, verifica el flag exacto, p. ej. `--list-devices`) y complétalo con WMI o la API del sistema para distinguir integrada de dedicada.
- Estado de energía (batería o corriente) mediante `Platform`.
- Todo detector devuelve `Option` o un valor "desconocido" con motivo; nunca hace panic.

### 6.2 GGUF y planificador de memoria

**Lector GGUF mínimo:** lee solo el encabezado y los metadatos (magic `GGUF`, versión, conteos y pares clave-valor), nunca los tensores. Extrae capas, `n_embd`, `n_head`, `n_head_kv`, longitud de clave y valor si existen, contexto máximo, número de expertos y tipo de cuantización. Prueba con archivos de metadatos de ejemplo en `tests/fixtures/`.

**Cálculo de memoria**

```
KV_bytes ≈ 2 × n_layer × n_ctx × n_head_kv × head_dim × bytes_por_elemento
```

Bytes por elemento: f16 = 2; q8_0 = 1.0625; q4_0 = 0.5625. Los modelos con ventana deslizante o capas híbridas usan menos KV, así que trata esta cifra como **cota superior estimada**.

```
requerido = pesos_en_RAM + KV_bytes + buffers_de_cómputo (≈10 % o 0.5–1 GB) + reserva_del_SO
reserva_del_SO = máx(2 GB, 15 % de la RAM total)
cabe si requerido ≤ 0.9 × RAM_disponible
```

Con GPU dedicada, calcula por separado lo que va a VRAM y lo que queda en RAM.

**Salida del planificador:** si cabe o no, el contexto máximo que cabe, y alternativas ordenadas (menor contexto, caché KV cuantizada, cuantización menor, reparto CPU/GPU, reparto de expertos). **Validación:** al cargar un modelo, compara la estimación con lo que reporta el motor en su log (tamaño del KV) y, si la build incluye herramientas de ajuste de memoria (verifica si existe algo como `llama-fit-params` o un flag `--fit`), úsalas como contraste.

---

## Al terminar

1. Verifica los criterios de aceptación.
2. Actualiza `docs/plan/PROGRESO.md` (sección 12 del contexto).
3. Haz commit.
4. Entrega el reporte y detente. No empieces la siguiente etapa.
