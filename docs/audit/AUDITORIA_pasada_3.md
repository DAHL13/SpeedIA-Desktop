# Informe de Auditoría de Software y Seguridad — SpeedIA (Pasada 3)

- **Commit auditado:** `5e36408c4c4ab45e3c4e0c62c0c65e7299c8c4ee` (`feat(tuner): implement Stage 5 autotuner, llama-bench driver, cache, and optimize UI`)
- **Documento de referencia:** `docs/audit/CONTEXTO_AUDITORIA_SpeedIA.md`
- **Relación con pasadas previas:** No repite hallazgos de la Pasada 1 (`docs/audit/AUDITORIA_pasada_1.md`, `H-01` a `H-16`); cuando un hallazgo toca el mismo archivo o área, se cita el ID previo y se documenta exclusivamente lo nuevo.
- **Alcance de la pasada 3:** Lector GGUF, planificador de memoria y heurísticas, autoajuste (`tuner.rs` y driver `bench.rs`), archivos de estado leídos del disco (`bench_cache.json`, `tuner_checkpoint.json`, `engine.json`, `profiles.json`), detectores de hardware (WMI, DXGI, `sysinfo`, `--list-devices`), todos los bloques `unsafe` del repositorio, pánicos (`unwrap`, `expect`, indexado, aritmética y `cargo clippy`), calidad y cobertura de pruebas, y accesibilidad básica / contraste / paridad de textos `es`/`en` en la interfaz.
- **Fuera de alcance:** Descargas, IPC, permisos/CSP de Tauri, dependencias/licencias, CI y lo ya cubierto en Pasada 1 y Pasada 2.

---

## 1. Resumen ejecutivo

La revisión del núcleo algorítmico, de datos, de hardware y de interfaz en la Pasada 3 confirma fortalezas relevantes: **cero usos de `.unwrap()` en código de producción**, una disciplina sólida en los 17 bloques/impls `unsafe` de producción (sin corrupción de memoria ni fugas de handles Win32/COM), paridad exacta de las 327 claves y placeholders entre `en.json` y `es.json`, y 105 pruebas automatizadas (95 registradas en Rust y 10 pruebas Vitest ejecutadas en verde).

No obstante, el análisis línea por línea y la ejecución de `cargo clippy` identifican **5 hallazgos altos, 8 medios, 1 bajo y 1 informativo (`H3-01` a `H3-15`)**, con incumplimiento de las **invariantes 8, 10 y 11** en los aspectos cubiertos por esta pasada:

1. **Stack overflow y amplificación de RAM en el lector GGUF (`H3-01`, Alta):** `skip_gguf_array_elements` carece de límite de recursión (un `.gguf` pequeño con arrays anidados aborta el proceso por *stack overflow*) y `parse_gguf_metadata` acumula hasta 100 000 pares clave/valor de hasta 16 MiB en `raw_entries` sin validar arquitectura ni tipo esperado.
2. **DoS por CPU en el planificador ante metadatos GGUF extremos (`H3-02`, Alta):** `max_fitting_gpu_layers` hace un escaneo lineal `1..=n_layers` dentro de la búsqueda binaria de `find_max_context`; un `.gguf` de ~150 bytes con `block_count = u32::MAX` provoca >10¹¹ iteraciones y congela el proceso.
3. **Doble descuento de `os_reserve` en `plan_memory` y ceguera ante GGUF multiparte (`H3-03`, Alta):** sumar `max(2 GiB, 15% total_ram)` a `ram_required` y compararlo contra `90% available_ram` provoca falsos `DoesNotFit` incluso cuando el modelo cabe al 100 % en VRAM; además, los modelos GGUF divididos (`split.count > 1`) se planifican usando solo el tamaño de un shard.
4. **Inconsistencias MoE en el autotuner y parseo roto de JSONL en `llama-bench` (`H3-05`, Alta):** `BenchRunParams` ignora por completo `cpu_moe`, midiendo modelos MoE sin `--cpu-moe`; y `extract_json_array_slice` busca el primer `[` y el último `]`, rompiendo cualquier salida JSONL (al capturar corchetes internos de `samples_ts`) o `stdout` con prefijos entre corchetes.
5. **Archivos de estado sin cota de tamaño ni validación de parámetros (`H3-08`, Alta) y escritura no atómica / sin bloqueo (`H3-09`, Media):** `bench_cache.json`, `tuner_checkpoint.json`, `engine.json`, `profiles.json` y perfiles importados se leen sin límite de tamaño; `bench_cache.json` y `tuner_checkpoint.json` no validan `EngineConfig`/`Profile`; `engine.json` se escribe con `fs::write` (no atómico) y se resetea silenciosamente si se corrompe, mientras un `profiles.json` corrupto impide lanzar incluso perfiles integrados.
6. **Otros defectos relevantes (Media):** sesgos de búsqueda por pasos, deriva acumulativa en la regla del 3 %, fallos de backoff OOM y perfiles marcados como medidos sin serlo (`H3-06`); colisiones de clave de caché entre backends CPU/Vulkan/CUDA de la misma versión de `llama.cpp` (`H3-07`); deduplicación DXGI que oculta GPUs idénticas y WMI sin caché ni timeout (`H3-10`); pánico por overflow en `Instant::now() + remaining_budget` y overflow en `(last_ok_ngl + ngl) / 2` (`H3-12`); fuertes brechas de pruebas incluyendo 0 tests de componentes UI (`H3-13`); y fallos de contraste WCAG AA, navegación por teclado ARIA y `html[lang]` estático (`H3-14`).

---

## 2. Hallazgos detallados

### [H3-01] Desbordamiento de pila (stack overflow) y consumo excesivo de memoria en el lector GGUF

- **Severidad:** Alta
- **Archivo y línea:**
  - `crates/speedia-core/src/gguf.rs:20-22` (`MAX_KV_COUNT`, `MAX_STRING_LEN`, `MAX_ARRAY_LEN`)
  - `crates/speedia-core/src/gguf.rs:366-411`, `428-437` (`parse_gguf_metadata`)
  - `crates/speedia-core/src/gguf.rs:583-603` (`should_retain_key`)
  - `crates/speedia-core/src/gguf.rs:683-712` (`read_or_skip_value`)
  - `crates/speedia-core/src/gguf.rs:756-789` (`skip_gguf_array_elements`)
  - `crates/speedia-core/src/gguf.rs:791-806` (`read_gguf_string`)
- **Qué ocurre y evidencia:**
  El lector GGUF establece límites individuales (`MAX_KV_COUNT = 100_000`, `MAX_STRING_LEN = 16 MiB`, `MAX_ARRAY_LEN = 2_000_000`), pero presenta cuatro huecos graves al parsear archivos no confiables:
  1. **Recursión sin límite de profundidad (`gguf.rs:768-780`):**
     ```rust
     9 => {
         let nested_type = read_u32(reader)?;
         let nested_count = read_u64(reader)?;
         if nested_count > MAX_ARRAY_LEN { ... }
         skip_gguf_array_elements(reader, nested_type, nested_count)?;
     }
     ```
     No existe contador máximo de profundidad para arrays anidados (`value_type = 9`).
  2. **Acumulación no acotada de memoria en `raw_entries` (`gguf.rs:378-411, 583-603, 683-690`):**
     `should_retain_key` retiene cualquier clave que termine en `.block_count`, `.embedding_length`, etc., sin comprobar que su prefijo coincida con `general.architecture` ni deduplicar claves repetidas. Además, `read_or_skip_value` lee y almacena en memoria cadenas de hasta 16 MiB (`value_type = 8`) siempre que `keep_value == true`, aunque esas claves arquitectónicas solo sean numéricas. Cada entrada retenida (`key` de hasta 16 MiB + `value` de hasta 16 MiB) permanece en `raw_entries` durante todo el bucle (`hasta 100_000` entradas). De forma similar, una cadena `general.architecture` de 16 MiB genera 10 claves derivadas en `428-437` (~160 MiB adicionales).
  3. **Asignación anticipada antes de leer (`gguf.rs:800`):** `read_gguf_string` ejecuta `let mut bytes = vec![0u8; len_usize];` antes de validar el tamaño real del archivo o leer de forma incremental, permitiendo que un archivo de pocos bytes fuerce una reserva de 16 MiB por llamada.
  4. **Ausencia de presupuesto global de bytes de metadatos y de elementos totales:** `skip_exact` puede recorrer miles de millones de bytes en archivos grandes o dispersos (100 000 claves × 16 MiB) y los arrays anidados multiplican el trabajo exponencialmente dentro de un único archivo.
- **Cómo explotarlo o en qué condiciones falla:**
  - **Cierre abrupto inmediato (stack overflow):** Un archivo `.gguf` de ~120 KiB con `metadata_kv_count = 1`, clave `"a"`, `value_type = 9` y 10 000 pares consecutivos `(elem_type = 9u32, count = 1u64)` (12 bytes por nivel) agota la pila del hilo (1 MiB por defecto en Windows) y provoca un **abort del proceso completo** al seleccionar el archivo en la UI o ejecutar `speedia-cli plan`.
  - **OOM:** Un `.gguf` manipulado con 100 entradas de clave `"x.block_count"` y valor `STRING` de 16 MiB consume >1.6 GiB de RAM solo al leer su cabecera.
- **Recomendación concreta:**
  - Añadir parámetro `depth: usize` con límite estricto (p. ej. `MAX_ARRAY_DEPTH = 8`) en `skip_gguf_array_elements` y un presupuesto global de bytes de sección de metadatos (p. ej. 256 MiB) y de elementos de array acumulados.
  - Reducir el límite máximo de longitud de clave GGUF (`MAX_KEY_LEN = 4096` bytes) y de `general.architecture` / `general.name` (p. ej. 256 / 4096 bytes), ignorar valores `STRING` en claves numéricas, y deduplicar `raw_entries` en un `HashMap` acotado (p. ej. máx. 64 entradas).
  - En `read_gguf_string`, leer con `take(len)` / buffer incremental en lugar de preasignar `vec![0u8; len_usize]` a ciegas.

---

### [H3-02] Denegación de servicio por bucle lineal `1..=n_layers` en `plan_memory` ante metadatos GGUF sin cota superior

- **Severidad:** Alta
- **Archivo y línea:**
  - `crates/speedia-core/src/gguf.rs:466-483` (`parse_gguf_metadata`)
  - `crates/speedia-core/src/planner.rs:527-544` (`max_fitting_gpu_layers`), `547-593` (`find_max_context`)
- **Qué ocurre y evidencia:**
  `parse_gguf_metadata` valida únicamente que `n_layer`, `n_embd` y `n_head` sean `> 0`, aceptando cualquier `u32` hasta `u32::MAX` (`4_294_967_295`), lo mismo que para `context_length`, `n_head_kv`, `key_length` y `value_length`.
  En equipos con GPU dedicada, `max_fitting_gpu_layers` (`planner.rs:534-542`) realiza un **recorrido lineal** desde `n_layers` hasta `1`:
  ```rust
  for layers in (1..=n_layers).rev() {
      let w = split_layer_bytes(gpu_weight_pool, layers, n_layers);
      let kv = split_layer_kv_bytes(total_kv, layers, n_layers);
      let buf = estimate_vram_compute_buffer_bytes(w, kv);
      if w.saturating_add(kv).saturating_add(buf) <= vram_budget {
          best = layers;
          break;
      }
  }
  ```
  A su vez, `find_max_context` (`584-591`) ejecuta hasta 32 iteraciones de búsqueda binaria sobre `1..=context_length`, llamando en cada iteración a `evaluate_configuration` -> `max_fitting_gpu_layers`, más las evaluaciones de `build_alternatives`.
- **Cómo explotarlo o en qué condiciones falla:**
  Un archivo `.gguf` sintético de ~150 bytes con `llama.block_count = 4_294_967_295` y `llama.context_length = 4_294_967_295` provoca en cualquier máquina con GPU dedicada (donde el KV cache o el modelo no caben al 100 % en VRAM) más de `32 × 4.29 × 10^9 ≈ 1.37 × 10^11` iteraciones aritméticas de 128 bits, colgando el hilo de planificación durante minutos u horas al inspeccionar el archivo.
- **Recomendación concreta:**
  - Reemplazar el bucle lineal de `max_fitting_gpu_layers` por búsqueda binaria sobre `0..=n_layers` (`O(log n_layers)`, máximo 32 pasos incluso para `u32::MAX`), dado que `w + kv + buf` es monótona creciente en `layers`.
  - Establecer límites de cordura en `parse_gguf_metadata` para los hiperparámetros arquitectónicos (p. ej. `n_layer <= 4096`, `n_head <= 4096`, `n_head_kv <= 4096`, `n_embd <= 1_048_576`, `context_length <= 16_777_216`).

---

### [H3-03] Doble descuento de la reserva del SO en `plan_memory` (falsos "No cabe" incluso con 100 % en GPU) y falta de soporte a GGUF multiparte

- **Severidad:** Alta
- **Archivo y línea:**
  - `crates/speedia-core/src/planner.rs:202-206` (`estimate_os_reserve_bytes`), `234-242`, `274-276`, `483-500` (`evaluate_configuration`), `595-609` (`classify_fit_status`)
  - `crates/speedia-core/src/gguf.rs:528-550` (`read_model_info`), `583-603` (`should_retain_key`)
- **Qué ocurre y evidencia:**
  1. **Doble descuento de `os_reserve` sobre `available_ram`:**
     `plan_memory` calcula:
     - `os_reserve = max(2 GiB, floor(0.15 * total_ram))` (`planner.rs:203-206`)
     - `ram_budget = floor(0.90 * available_ram)` (`planner.rs:241`)
     y luego `evaluate_configuration` (`484-488`) exige:
     ```rust
     let ram_required = ram_weights
         .saturating_add(ram_kv)
         .saturating_add(ram_compute)
         .saturating_add(os_reserve);
     let ram_fits = ram_required <= ram_budget;
     ```
     `available_ram` (`sysinfo::System::available_memory()`) ya descuenta la memoria ocupada por el SO y aplicaciones abiertas; aplicar sobre ella un factor del 90 % *y además* exigir espacio libre adicional igual al 15 % de la RAM *total* dentro de `ram_required` provoca que la condición `os_reserve > 0.90 * available_ram` falle con **0 bytes de modelo en RAM**.
  2. **Modelos GGUF divididos en múltiples archivos (`split.count > 1`):**
     `read_model_info` (`gguf.rs:532`) asigna `file_size_bytes = fs_meta.len()` del único archivo abierto y `should_retain_key` ignora las claves estándar `split.count` y `split.no`. En modelos grandes distribuidos en shards (`*-00001-of-00008.gguf`), `llama.cpp` carga todos los shards automáticamente al abrir el primero, pero SpeedIA planifica la memoria usando únicamente el tamaño del primer shard (~12.5 % del modelo real).
- **Cómo explotarlo o en qué condiciones falla:**
  - **Estación de trabajo con 64 GiB RAM, RTX 4090 (24 GiB VRAM) y 10 GiB de RAM disponible:** Para un modelo 8B de 5 GiB descargado al 100 % en GPU (`ram_weights = 0`, `ram_kv = 0`, `ram_compute = 0`), `os_reserve = 9.6 GiB > ram_budget = 9.0 GiB` -> `plan_memory` reporta `FitStatus::DoesNotFit` y `max_context_tokens = 0` pese a tener 10 GiB de RAM libre y 18 GiB de VRAM libre. En general, en cualquier PC con `< 16.67 %` de RAM libre (o `< 2.22 GiB` libres en PCs de 8–12 GiB), **ningún modelo de ningún tamaño cabe**. El mismo sesgo dispara falsos `FitsTight` (`599-600`) y desactiva `suggested_mlock` (`276`) prematuramente.
  - **Modelo 70B dividido en 8 archivos de 5 GiB (`00001-of-00008.gguf`):** en una laptop con 16 GiB libres, SpeedIA informa `Fits` (estimando 5 GiB) y al arrancar `llama-server` se produce OOM o thrashing severo al cargar los 40 GiB reales.
- **Recomendación concreta:**
  - Separar claramente la reserva del SO del presupuesto del modelo: calcular el presupuesto seguro de RAM para el proceso como `min(floor(0.90 * available_ram), available_ram.saturating_sub(os_reserve_margin))` (o usar `os_reserve` solo cuando se parte de `total_ram`, sin sumarlo de nuevo dentro de `ram_required` cuando el modelo está en GPU), y exigir un mínimo fijo pequeño de RAM de proceso (p. ej. 256–512 MiB) cuando el modelo está 100 % en VRAM.
  - Retener `split.count` / `split.no` en `gguf.rs`, detectar los archivos hermanos `*-NNNNN-of-MMMMM.gguf` para sumar su tamaño total en `file_size_bytes` y emitir una advertencia explícita si faltan shards o no se pudieron sumar.

---

### [H3-04] Inconsistencias en la planificación y heurísticas para MoE, reparto de capas `-ngl` y cuantizaciones desconocidas

- **Severidad:** Media
- **Archivo y línea:**
  - `crates/speedia-core/src/planner.rs:244-284`, `428-478`, `505-515`, `558-573`, `754-802`, `842-861`
  - `crates/speedia-core/src/heuristics.rs:257-266`
  - `crates/speedia-core/src/gguf.rs:133-174`, `234-240`, `516-523`
- **Qué ocurre y evidencia:**
  1. **Contradicción entre `suggested_cpu_moe` y `suggested_gpu_layers` (`planner.rs:255, 277-284`, `heuristics.rs:257-266`):**
     - `plan_memory` evalúa la configuración base con `cpu_moe_offload = false` (`255`), obteniendo `layers_offloaded` bajo el supuesto de que todos los expertos MoE van a VRAM. A continuación establece `suggested_gpu_layers = Some(eval.vram.layers_offloaded)` (`277`) y `suggested_cpu_moe = true` (`278-283`). `heuristics.rs` aplica ambos valores a `EngineConfig`, dejando la mayoría de capas de atención y KV cache en CPU pese a que con `--cpu-moe` cabrían en GPU.
     - En equipos **sin GPU dedicada** (`dedicated_gpu.is_none()`), la condición `dedicated_gpu.is_none() || ...` (`planner.rs:279`) activa `suggested_cpu_moe = true`, haciendo que `heuristics.rs` emita `--cpu-moe` en máquinas solo-CPU.
     - En `evaluate_configuration` (`431`), se asume una proporción fija de `25 %` para pesos en GPU con `--cpu-moe` sin aprovechar `expert_count` / `expert_used_count` ya parseados (en modelos con 64–256 expertos como DeepSeek-V3 o Qwen3-MoE, la atención+capas compartidas representan ~3–10 %, sobreestimando el uso de VRAM hasta 3–8×), y `find_max_context` (`570`) nunca evalúa con `cpu_moe_offload = true`.
  2. **Discontinuidad en `split_layer_bytes` y desfase con `-ngl` de `llama.cpp` (`planner.rs:505-515`):**
     Para `layers_offloaded < n_layers` usa `layers / (n_layers + 1)`, pero para `layers_offloaded == n_layers` devuelve `100 %` de `total_bytes`. En `llama.cpp`, `-ngl n_layers` deja la capa `output` (`lm_head`) y los embeddings en RAM (requiriendo `n_layers + 1` o `999` para offload completo), provocando un salto discreto en el cálculo y subestimación de RAM al asignar `n_layers`.
  3. **Cuantizaciones raras/desconocidas y tabla `approx_bits_per_weight`:**
     - En `gguf.rs:516-523`, si un modelo nuevo trae un `general.file_type` numérico no mapeado (`Unknown { file_type: Some(n) }`), no se intenta `from_filename_hint` (que además omite `TQ1_0` y `TQ2_0`), y `planner.rs:754` salta por completo las alternativas `LowerQuantization` cuando `approx_bits_per_weight()` devuelve `None` (pese a que `next_lower_candidates()` ya tiene fallback `16.0`).
     - En `gguf.rs:235-239`, `IQ3M` (`3.2`) tiene menos bpw que `IQ3S` (`3.4`) y `Q2K` (`3.35`), lo cual contradice los tamaños reales de bloque ggml (`IQ3_M` > `IQ3_S` > `Q2_K`).
     - En `planner.rs:846`, `extract_mib_or_gib_after_equals` no filtra `val.is_finite() && val >= 0.0` (un token `"inf MiB"` saturaría a `u64::MAX`).
- **Cómo explotarlo o en qué condiciones falla:**
  Al planificar Mixtral 8x7B (26 GiB, 32 capas) en una RTX 4060 de 8 GiB, `suggest_config` genera `--cpu-moe -ngl ~8` en lugar de `--cpu-moe -ngl 32`, degradando drásticamente la velocidad de inferencia. En un portátil solo-CPU con el mismo modelo, emite `--cpu-moe` innecesariamente (que en builds antiguos genera un aviso de flag omitido).
- **Recomendación concreta:**
  - Activar `suggested_cpu_moe` solo cuando exista GPU dedicada (o backend GPU) y `layers_offloaded < total_layers`, y en ese caso recalcular `suggested_gpu_layers` y `max_context_tokens` con `cpu_moe_offload = true` (estimando la proporción no-experto en función de `expert_count`).
  - Alinear `split_layer_bytes` con `n_layers + 1` (o recomendar `n_layers + 1` / `999` cuando cabe completo con embeddings/output en VRAM).
  - Permitir fallback `from_filename_hint` para `Unknown { file_type: Some(_) }`, añadir `TQ1_0`/`TQ2_0`, corregir los bpw de `IQ3M`/`IQ3S`/`Q2K`, y validar `val.is_finite() && val >= 0.0` en `extract_mib_or_gib_after_equals`.

---

### [H3-05] `BenchRunParams` ignora `cpu_moe` y el parser JSON de `llama-bench` rompe la ruta JSONL y falla ante corchetes en stdout

- **Severidad:** Alta
- **Archivo y línea:**
  - `crates/speedia-core/src/tuner.rs:98-140` (`BenchRunParams`), `143-293` (`build_llama_bench_args`), `2513-2527` (`config_bench_signature`)
  - `crates/speedia-core/src/tuner.rs:296-308` (`compute_median`), `392-498` (`parse_llama_bench_json`, `extract_json_array_slice`)
- **Qué ocurre y evidencia:**
  1. **`cpu_moe` descartado en todos los benchmarks (`tuner.rs:99-139, 2513-2527`):**
     `BenchRunParams` incluye `n_cpu_moe: Option<u32>` pero **no tiene campo `cpu_moe: bool`**. `heuristics.rs:257-300` configura los modelos MoE con `cpu_moe: true` y `n_cpu_moe: None`. Al invocar `BenchRunParams::from_config`, `cpu_moe` se pierde silenciosamente y `build_llama_bench_args` nunca pasa `--cpu-moe` (ni `-ncmoe <n_layer>`). Asimismo, `config_bench_signature` (`2513-2527`) omite `cpu_moe` y `override_tensors`.
  2. **`extract_json_array_slice` rompe el soporte JSONL y es frágil ante logs con `[...]` (`tuner.rs:400-421, 494-498`):**
     ```rust
     fn extract_json_array_slice(text: &str) -> Option<&str> {
         let start = text.find('[')?;
         let end = text.rfind(']')?;
         (end > start).then(|| &text[start..=end])
     }
     ```
     Cuando `llama-bench` emite JSONL (un objeto `{...}` por línea con `"samples_ts": [150.0, 151.0]`), `find('[')` coincide con el `[` interno de `"samples_ts"` en la línea 1 y `rfind(']')` con el `]` de la línea 2. `extract_json_array_slice` devuelve `Some(...)`, entra en la rama `if` (`400-403`) y falla con `failed to parse JSON array`, **haciendo inalcanzable la rama JSONL (`404-421`)** siempre que exista el campo `samples_ts`. Del mismo modo, en salida `-o json`, cualquier línea informativa previa en `stdout` con `[...]` (p. ej. `[Vulkan] ...`) corrompe el slice extraído.
  3. **Falta comprobación `.is_finite()` tras la mediana (`tuner.rs:306, 450-462`):** Si dos muestras extremas hacen que `(clean[mid - 1] + clean[mid]) / 2.0` desborde a `f64::INFINITY`, `.filter(|v| *v > 0.0)` acepta `Infinity` como velocidad válida.
- **Cómo explotarlo o en qué condiciones falla:**
  - En cualquier modelo MoE (Mixtral, Qwen-MoE, DeepSeek), el autotuner mide sin `--cpu-moe`, produciendo OOM en VRAM o seleccionando un `-ngl` subóptimo que no corresponde a cómo luego arrancará `llama-server` (que sí recibe `--cpu-moe`).
  - Cualquier build o configuración de `llama-bench` que imprima un aviso con `[...]` en `stdout` antes del array JSON (o emita JSONL) falla sistemáticamente en todos los trials con `InvalidOutput`.
- **Recomendación concreta:**
  - Propagar `cpu_moe` en `BenchRunParams` y `config_bench_signature` (incluyendo también `override_tensors`), traduciendo `cpu_moe == true` a `--cpu-moe` (si está soportado por `llama-bench`) o `-ncmoe <n_layer>` como respaldo en `llama-bench`.
  - En `parse_llama_bench_json`, intentar primero parsear líneas JSONL válidas cuando no haya una línea que comience por `[`, o usar un `serde_json::Deserializer::from_str` escaneando desde cada `[` que comience un array JSON de objetos, y exigir `v.is_finite() && v > 0.0` tras `compute_median` (y calcular la mediana par como `a + (b - a) / 2.0` para evitar overflow).

---

### [H3-06] Defectos algorítmicos en la búsqueda por pasos, regla de ruido del 3 %, backoff OOM y perfiles generados en el autotuner

- **Severidad:** Media
- **Archivo y línea:**
  - `crates/speedia-core/src/tuner.rs:666-674` (`batch_candidates`), `1479-1505` (Baseline OOM), `1550-1683` (`try_candidate`, `accept_tg`/`accept_pp`/`accept_kv`), `1725-1892` (Pasos 2 y 3), `1938-1980` (Paso 5), `2120-2318` (`generate_three_profiles`), `2513-2527` (`config_bench_signature`)
- **Qué ocurre y evidencia:**
  *(Complementa `H-12`, que cubrió falsos OOM con `exit 0` y falta de timeout por trial; aquí se listan únicamente los defectos algorítmicos de `tuner.rs`.)*
  1. **Mutación de `best_config` dentro del mismo paso y contaminación de `ubatch_size`:**
     - `try_candidate` actualiza `best_meas` en caliente cada vez que un candidato supera en >= 3 % al anterior. Esto introduce dependencia del orden: si el candidato 1 mejora +3.5 % y el candidato 2 mejora +6.4 % sobre el inicio del paso (+2.8 % sobre el candidato 1), el candidato 2 se descarta por la regla del 3 %.
     - En el Paso 3 (`BatchSize`, `1815-1820`), si `b = 128` se acepta, `cand.ubatch_size` se recorta a `128` y sobrescribe `best_config.ubatch_size`. Los candidatos restantes del paso (`b = 256, 512, 1024`) se ejecutan entonces lastrados con `ub = 128` en lugar de su `ub` original (`512`). Además, `batch_candidates` (`667`) solo prueba `[128, 256, 512, 1024]`, excluyendo `2048` pese a que `Fast` parte de `2048`.
  2. **Deriva acumulativa de `tg`/`pp` y clasificación errónea de `RejectedNoise`:**
     - `accept_pp` (`1675-1678`) admite hasta un -3 % de caída en `tg` en *cada* aceptación; a lo largo de hasta 9 candidatos (`-b`, `-ub`, `-fa` en `LongContext`), `tg` puede degradarse acumulativamente (`0.97^k`, >10 %) respecto al mejor `tg` encontrado en los Pasos 1–2. De modo análogo, `accept_tg` (`1671-1674`) permite hasta -30 % en `pp` *por cada aceptación*.
     - En `1596-1599`, cualquier candidato rechazado con `tg_delta > 0.0 || pp_delta > 0.0` se clasifica como `TrialOutcome::RejectedNoise`, etiquetando como "ruido (< 3 %)" un candidato cuya `tg` cayó un 50 % solo porque su `pp` subió un 0.1 % (o uno que ganó +15 % en `tg` pero fue rechazado por caer >30 % en `pp`).
  3. **Huecos en recuperación ante OOM (`1479-1505`, `1726-1792`, `1943-1951`):**
     - En el Paso 0 (Baseline), si `candidate.gpu_layers` es `None` (caso de iGPUs sin GPU dedicada, donde `llama-bench` Vulkan/Metal descarga por defecto a GPU), `candidate.gpu_layers.filter(|&n| n > 0)` es `None`, por lo que nunca intenta retroceder a `-ngl 0`.
     - En el Paso 2 (`GpuLayers`), si el ensayo de retroceso `mid = (last_ok_ngl + ngl) / 2` (`1757-1776`) también falla con OOM, el error se descarta con `let (b_action, _) = ...` (`1761`) sin actualizar `oom_ngl_ceiling` ni bisecar más. Si el OOM ocurrió en Baseline (`oom_ngl_ceiling = 28`), el Paso 2 omite `ngl = 28` (`1728`) y nunca prueba el punto medio `21`. Además, `last_ok_ngl` es una variable local no persistida en `TunerCheckpoint`: al cancelar y reanudar en mitad del Paso 2 se pierde el último `-ngl` válido y el backoff pendiente.
     - `config_bench_signature` (`2513-2527`) distingue `ctk=None` de `ctk=Some(F16)`: si Baseline arrancó con `None` (f16 implícito), sufrió OOM y cayó a `Some(Q8_0)`, el Paso 5 (`1943-1951`) genera `Some(F16)`, cuya firma no figura en `tested_set`, volviendo a provocar OOM.
  4. **Perfiles derivados etiquetados como medidos sin coincidir con la configuración medida (`2151-2315`):**
     - `Fast` sobrescribe `no_mmap`/`mlock`/`ctx_size` con `fast_heur` (sin reevaluar si el tuner redujo `-ngl` por OOM y aumentó la RAM necesaria, arriesgando activar `--mlock` en RAM justa).
     - `LongContext` cambia `cache_type_k/v = Q8_0`, `ctx_size = 32K`, `no_mmap = false`, `mlock = false` sobre un ensayo medido en F16/8K y declara `estimated_only: false` (`2244`).
     - `Lightweight` sobreescribe `threads = Some(light_thread_cap)`, `batch_size`, `ubatch_size`, `cache_type_k/v` y `mlock` sobre un ensayo previo y mantiene `estimated_only: false` (`2270, 2313`), y omite acotar `batch_size`/`ubatch_size` a `ctx_size` cuando `ctx_size < 512`.
- **Cómo explotarlo o en qué condiciones falla:**
  Se manifiesta en ejecuciones reales con múltiples candidatos cercanos al óptimo, en equipos con iGPU Vulkan donde el baseline hace OOM con `-ngl` por defecto, en cancelación/reanudación durante el Paso 2, y en todos los reportes finales donde `LongContext`/`Lightweight` muestran velocidades medidas de otra configuración como si fueran propias.
- **Recomendación concreta:**
  - Evaluar todos los candidatos de cada paso partiendo de la misma `step_entry_config`, seleccionar el mejor candidato del paso y aceptarlo solo si supera en `>= 3 %` a `step_entry_meas` (y respetando guardas respecto al óptimo global de `tg`/`pp`, no solo respecto al ensayo inmediatamente anterior).
  - Separar el criterio de `RejectedNoise` según la métrica objetivo del paso (primaria en `(0, 3%)` y guardas satisfechas).
  - En Baseline OOM, si `gpu_layers.is_none()` y el backend tiene GPU, probar `Some(0)`; persistir `last_ok_ngl` en `TunerCheckpoint`; manejar `OutOfMemory` en el ensayo de backoff actualizando `oom_ngl_ceiling`; y normalizar `None` == `Some(F16)` en `config_bench_signature`.
  - Marcar `estimated_only: true` cuando `LongContext`/`Lightweight` alteren parámetros no medidos (o ejecutar una medición de verificación), y recalcular `mlock`/`no_mmap` de `Fast` usando el `gpu_layers` final real.

---

### [H3-07] Colisiones en la clave de caché (`BenchCacheKey`), divergencia de versión entre `llama-server`/`llama-bench` y reanudación inconsistente de checkpoints

- **Severidad:** Media
- **Archivo y línea:**
  - `crates/speedia-core/src/tuner.rs:680-858` (`compute_hardware_hash`, `BenchCacheKey`), `920-951` (`find`, `find_for_environment`, `upsert`), `1213-1258`, `1314-1343`, `1902`, `2089-2099`
  - `crates/speedia-engine/src/bench.rs:439`
  - `src-tauri/src/lib.rs:395`, `480`, `1255`, `1305-1318`, `1333-1394`, `1584-1586`
- **Qué ocurre y evidencia:**
  1. **Colisión de `BenchCacheKey` entre backends distintos, metas y cargas de trabajo:**
     - `BenchCacheKey` (`tuner.rs:792-800`) consta de `model_fast_hash`, `quantization`, `engine_version`, `hardware_hash`, `power_state` y `allow_kv_quality_loss`. **Omite:** (a) el backend compilado en `llama-bench` (`caps.backends`), (b) `goal` (aunque `goal == LongContext` cambia la regla de aceptación de Flash Attention en `tuner.rs:1902`), y (c) el perfil de carga (`n_prompt`, `n_gen`, `repetitions`, `extended_thermal_test`).
     - Las compilaciones CPU, Vulkan y CUDA de un mismo release de `llama.cpp` imprimen el **mismo `--version`** (y si `--version` falla, todas colapsan a `"unknown"` en `tuner.rs:821`). Si el usuario cambia de binario CPU a Vulkan de la misma versión (o ejecuta desde CLI donde `hardware.gpus` viene de DXGI con `backend = Unknown`), `engine_version` y `hardware_hash` son idénticos: **colisión de caché**, devolviendo la configuración CPU como óptima para Vulkan.
     - `BenchCacheKey::digest()` concatena cadenas con `'|'` sin prefijo de longitud y `BenchCacheStore::upsert()` (`946`) sobrescribe comprobando solo `e.key_digest == digest` sin verificar `e.key == key` (a diferencia de `find()` en `924`).
  2. **Divergencia de clave entre `llama-bench` y `llama-server`, y bypass de `allow_kv_quality_loss`:**
     - `run_autotune_with_engine` (`bench.rs:439`) guarda el reporte usando `probe.capabilities.version` de `llama-bench`, mientras `src-tauri/src/lib.rs:395, 480, 1255, 1336` consultan la caché usando la versión de `llama-server`. Si difieren o uno no la reporta, la caché nunca coincide al hidratar perfiles.
     - `find_cached_tuner_report` (`src-tauri/src/lib.rs:1312-1313`) usa `find_for_environment`, que ignora `allow_kv_quality_loss`: si existe un resultado con `allow_kv_quality_loss = true` (`q8_0` KV) y ninguno con `false`, se aplica a los perfiles integrados aunque el usuario haya desmarcado la pérdida de calidad KV.
  3. **Reanudación de checkpoint con opciones distintas y estado erróneo al agotar presupuesto:**
     - `run_autotune` (`1318`) solo comprueba `loaded.cache_key == cache_key` al reanudar, sin verificar `loaded.options` (`extended_thermal_test`, `n_prompt`/`n_gen`/`repetitions`, `goal`) ni `binary_path`. Reanudar con carga distinta mezcla mediciones incomparables en `completed_trials` y `best_meas`.
     - Cuando `budget_exhausted == true`, `tuner.rs:2089` no escribe `bench_cache.json` ni elimina `tuner_checkpoint.json`, pero `src-tauri/src/lib.rs:1584-1585` fija `cached_report_available: true` y `checkpoint: None`. Al recargar la vista aparece un checkpoint agotado (`elapsed_ms >= budget_secs`) cuya reanudación falla o termina con 0 ensayos nuevos.
- **Cómo explotarlo o en qué condiciones falla:**
  Instalar `llama.cpp b13091` CPU, optimizar un modelo y luego cambiar a `llama.cpp b13091` Vulkan: la optimización devuelve un *cache hit* instantáneo con los parámetros de CPU (`-ngl` ausente/0) sin medir la GPU. Igualmente, cancelar una optimización con presupuesto agotado deja un checkpoint zombi irrecuperable hasta que se descarta manualmente.
- **Recomendación concreta:**
  - Incluir `bench_backends` (ordenado), `workload` (`n_prompt`, `n_gen`, `repetitions`, `extended_thermal_test`) y `goal` (o hacer el descenso independiente de `goal`) en `BenchCacheKey`, prefijar longitudes en `digest()` y verificar `e.key == key` en `upsert()`.
  - En `TunerCheckpoint`, verificar coincidencia de `options` de carga y `binary_path` antes de reanudar; al agotarse el presupuesto, eliminar el checkpoint o reiniciar `elapsed_ms` en reanudación explícita, y fijar `cached_report_available: !report.budget_exhausted` en `src-tauri/src/lib.rs:1584`.

---

### [H3-08] Lectura sin cota de tamaño, falta de validación de parámetros y manejo destructivo/bloqueante ante corrupción en archivos de estado JSON

- **Severidad:** Alta
- **Archivo y línea:**
  - `crates/speedia-core/src/tuner.rs:893-910` (`BenchCacheStore::validate/load_from_path`), `1075-1088` (`TunerCheckpoint::validate/load_from_path`), `1317`, `2091`
  - `crates/speedia-engine/src/discovery.rs:89-110` (`load_settings`)
  - `crates/speedia-core/src/profile.rs:110-113` (`Profile::import_from_path`), `157-185` (`ProfileStore::validate/load_from_path`)
  - `src-tauri/src/lib.rs:59, 376-431, 483-495, 954, 1004, 1069, 1112, 1184, 1232, 1372-1375, 1559`
- **Qué ocurre y evidencia:**
  *(Complementa `H-01` sobre `extra_args` y `H-07` sobre `restore.json`; aquí se auditan `bench_cache.json`, `tuner_checkpoint.json`, `engine.json`, `profiles.json` y la importación de perfiles.)*
  1. **Ausencia de límite de tamaño en disco:** Ninguna función de lectura (`BenchCacheStore::load_from_path`, `TunerCheckpoint::load_from_path`, `load_settings`, `ProfileStore::load_from_path`, `Profile::import_from_path`) comprueba el tamaño del archivo antes de invocar `fs::read_to_string`. Además, `BenchCacheStore::upsert` nunca limita ni evicta entradas, por lo que `bench_cache.json` crece sin tope y se lee y deserializa íntegramente en cada `list_profiles` y `get_tuner_status`.
  2. **Validación incompleta o ausente tras deserializar:**
     - `BenchCacheStore::validate()` (`tuner.rs:893-899`) solo comprueba los strings `schema`: **no valida** `EngineConfig::validate_parameters()`, `Profile::validate()`, `key_digest == key.digest()` ni que `tg_tokens_per_sec`/`pp_tokens_per_sec` sean finitos y positivos. Sin embargo, `src-tauri/src/lib.rs:412-430` y `483-495` inyectan `tuned.profile.config` directamente desde `bench_cache.json` para lanzar perfiles integrados.
     - `TunerCheckpoint::validate()` (`tuner.rs:1075-1077`) solo valida `schema`: no valida `baseline_config`/`current_best_config` ni que las velocidades sean `> 0.0` (un `tg_tokens_per_sec <= 0.0` corrompe `accept_tg` y `pct_delta`).
     - `load_settings()` (`discovery.rs:106-108`) acepta tanto `ENGINE_SETTINGS_SCHEMA_V1` como `ENGINE_CONFIG_SCHEMA_V1` y **no valida** que `settings.host` sea loopback ni `settings.port > 0` (ni que `max_restart_attempts` esté acotado).
     - `ProfileStore::validate()` (`profile.rs:157-174`) no rechaza IDs duplicados dentro de `custom_profiles`.
  3. **Políticas inconsistentes y destructivas ante corrupción:**
     - **`engine.json` corrupto:** todos los llamadores (`src-tauri/src/lib.rs:59, 378, 662, 703, 782, 899, 1032, 1493`, `discovery.rs:235`, `bench.rs:67`) usan `.unwrap_or_default()`, perdiendo silenciosamente preferencias críticas (como `system_dry_run`, `custom_binary_path`, `selected_engine_id`, `switch_power_plan`) y sobrescribiendo el archivo en el siguiente guardado.
     - **`bench_cache.json` corrupto:** `tuner.rs:2091` usa `.unwrap_or_default()`, destruyendo toda la caché anterior sin respaldo ni aviso al guardar un nuevo reporte.
     - **`tuner_checkpoint.json` corrupto:** `get_tuner_status` (`lib.rs:1373`) silencia el error con `.ok()`, mientras `run_autotune(..., resume: true)` aborta en `1317`.
     - **`profiles.json` corrupto:** hace fallar `list_profiles`, `set_active_profile`, `save_custom_profile`, `delete_custom_profile`, `import_profile_json` y **`launch_with_profile`** (`lib.rs:1232`), bloqueando el lanzamiento incluso de los perfiles integrados hasta que el usuario borre manualmente el archivo en disco.
- **Cómo explotarlo o en qué condiciones falla:**
  - Seleccionar al importar un perfil un archivo JSON enorme (p. ej. 500 MiB–2 GiB) agota la memoria del proceso (OOM).
  - Un `bench_cache.json` manipulado con `threads: 0`, `ctx_size: 0`, `override_tensors` malformados o `extra_args` (ver `H-01`) se carga sin error en `BenchCacheStore::load_from_path` y se propaga al lanzamiento de perfiles integrados.
  - Un `engine.json` editado con `"host": "0.0.0.0"` o `"port": 0` rompe silenciosamente la previsualización y el arranque de todos los perfiles integrados.
  - Un `profiles.json` truncado impide usar la app para lanzar cualquier modelo.
- **Recomendación concreta:**
  - Crear un helper compartido `read_bounded_json_file(path, max_bytes)` (p. ej. 256 KiB para `engine.json` y perfiles importados, 2 MiB para `profiles.json` y `tuner_checkpoint.json`, 16 MiB para `bench_cache.json`), y añadir poda LRU (p. ej. máx. 100 entradas) en `BenchCacheStore::upsert`.
  - Validar completamente el contenido en `BenchCacheStore::validate()`, `TunerCheckpoint::validate()`, `load_settings()` (loopback host, `port > 0`, eliminar aceptación de `ENGINE_CONFIG_SCHEMA_V1`) y unicidad de IDs en `ProfileStore::validate()`.
  - Ante archivos de estado corruptos, renombrar a `<archivo>.corrupt.<timestamp>.bak`, emitir advertencia visible al usuario y degradar de forma segura sin destruir evidencia ni bloquear el arranque de perfiles integrados.

---

### [H3-09] Escritura no atómica de `engine.json` y colisiones por `.tmp` fijo / falta de bloqueo en `profiles.json`, `bench_cache.json` y `tuner_checkpoint.json`

- **Severidad:** Media
- **Archivo y línea:**
  - `crates/speedia-engine/src/discovery.rs:113-124` (`save_settings`)
  - `crates/speedia-core/src/profile.rs:370-386` (`write_atomic`)
  - `crates/speedia-core/src/tuner.rs:2529-2545` (`write_atomic`), `1363`
  - `src-tauri/src/lib.rs:662-674`, `703-705`, `782-794`, `899-903`, `1004-1017`, `1069-1088`, `1232-1240`, `1558-1568`
- **Qué ocurre y evidencia:**
  *(Complementa `H-03` sobre `restore.json.tmp` y `H-02` sobre `installed_engines.json`; aquí se cubren los 4 archivos de estado del alcance de la Pasada 3.)*
  1. **Escritura directa no atómica en `engine.json` (`discovery.rs:118`):** `save_settings` escribe con `std::fs::write(&path, json)` sin archivo temporal ni `sync_all()`. Una caída o cierre forzado a mitad de escritura trunca `engine.json`.
  2. **Archivo temporal fijo `.tmp` sin limpieza ni serialización en `profile.rs:376-384` y `tuner.rs:2535-2543`:**
     Ambas copias duplicadas de `write_atomic` usan `<path>.tmp` determinista sin PID ni nonce, no borran `.tmp` en caso de error de `write_all`/`sync_all`/`rename`, y carecen de mutex o bloqueo de archivo alrededor del ciclo leer-modificar-escribir.
  3. **Actualizaciones perdidas y errores silenciosos:** En `src-tauri/src/lib.rs`, múltiples comandos `spawn_blocking` y el hilo de `start_autotune` modifican `engine.json` y `profiles.json` en paralelo sin sincronización, y varios sitios (`tuner.rs:1363`, `lib.rs:705, 794, 1240, 1568`) descartan los errores de guardado con `let _ = ...`.
- **Cómo explotarlo o en qué condiciones falla:**
  - En Windows, dos comandos concurrentes (p. ej. `start_autotune` terminando y guardando `profiles.json` mientras el usuario guarda un perfil o cambia de perfil desde la bandeja, o CLI + GUI escribiendo `bench_cache.json` / `tuner_checkpoint.json`) colisionan sobre el mismo `.tmp` o fallan en `fs::rename` con `ERROR_SHARING_VIOLATION` / `ERROR_ACCESS_DENIED`, provocando pérdida silenciosa de actualizaciones o fallos intermitentes.
  - Un apagón durante `save_settings` deja `engine.json` vacío/corrupto, que luego se sobrescribe con valores por defecto (`H3-08`).
- **Recomendación concreta:**
  - Centralizar un único helper `write_atomic_unique(path, bytes)` con nombre temporal único (`<nombre>.<pid>.<contador>.tmp`), `sync_all()`, limpieza del temporal ante error y sustitución segura en Windows; utilizarlo también en `save_settings` (`engine.json`).
  - Serializar los ciclos leer-modificar-escribir de `engine.json`, `profiles.json`, `bench_cache.json` y `tuner_checkpoint.json` mediante un mutex en `AppEngineState` (y lock file cuando convivan GUI y CLI), y registrar/propagar los errores de escritura en lugar de descartarlos con `let _ = ...`.

---

### [H3-10] Deduplicación DXGI descarta GPUs idénticas, WMI sin caché ni timeout, y errores en parseo/clasificación de GPUs

- **Severidad:** Media
- **Archivo y línea:**
  - `crates/speedia-platform/src/windows.rs:494-527` (`query_ram_hardware_details`), `529-596` (`query_system_gpus`)
  - `crates/speedia-core/src/hardware.rs:241-247` (`interpret_wmi_physical_memory`), `344-427` (`classify_gpu_kind`), `430-466` (`parse_llama_list_devices`), `534-597` (`merge_gpu_info`)
- **Qué ocurre y evidencia:**
  1. **GPUs idénticas eliminadas por DXGI (`windows.rs:570-573`):**
     ```rust
     let dedup_key = (desc.VendorId, desc.DeviceId, name.clone());
     if !seen.insert(dedup_key) {
         continue;
     }
     ```
     Dos adaptadores físicos idénticos comparten `VendorId`, `DeviceId` y `Description`; lo que los distingue en DXGI es `desc.AdapterLuid`. Al deduplicar sin `AdapterLuid`, las GPUs adicionales se descartan silenciosamente. (Asimismo, `planner.rs:382` solo planifica sobre una única GPU dedicada.)
  2. **WMI bloqueante sin caché ni timeout (`windows.rs:494-527`):**
     `query_ram_hardware_details()` crea un hilo nuevo y abre una conexión WMI (`WMIConnection::new()` + consulta `Win32_PhysicalMemory`) en **cada** invocación de `detect_hardware()` (ejecutada repetidamente en `list_profiles`, `get_tuner_status`, `plan_model`, `launch_with_profile` y `start_autotune`). Internamente `wmi 0.18.4` usa `WBEM_FLAG_CONNECT_USE_MAX_WAIT` (espera de hasta 2 minutos) y no existe timeout ni caché en memoria para estos metadatos estáticos de RAM (DDR/velocidad/canales/módulos). *(Nota positiva: se verificó en el código fuente de `wmi 0.18.4` que `WMIConnection::new()` inicializa COM vía `CoIncrementMTAUsage()`, tolera `RPC_E_TOO_LATE` y convierte `CIM_UINT64` correctamente en un hilo dedicado.)*
  3. **Falsos positivos de dispositivos en `parse_llama_list_devices` (`hardware.rs:430-466`):**
     Cualquier línea con `:` que no empiece por `ggml_`, `load_backend`, `cpu` o `available devices:` (p. ej. `warning: ...`, `info: ...`, rutas con unidad Windows `C:\...`) se registra como un dispositivo GPU válido con backend no-CPU (`infer_backend_from_device_id`), provocando que `gpu_layers_candidates` (`tuner.rs:629-637`) asuma presencia de GPU.
  4. **Clasificación errónea de iGPUs como dedicadas (`hardware.rs:397-419, 569`):**
     - APUs AMD con nombre `"AMD Radeon RX Vega 8"` coinciden primero con `lower.contains("rx ")` (`397`) antes de comprobar `"vega"` (`405`), clasificándose erróneamente como `Dedicated`.
     - Si DXGI falla o `find_matching_system_gpu` no logra emparejar el nombre reportado por `llama.cpp` (p. ej. Vulkan en una iGPU reportando 16 GiB de memoria compartida), `merge_gpu_info` (`569`) clasifica la iGPU como `Dedicated` al superar `4 GiB`, haciendo que el planificador doble-cuente la misma RAM como VRAM + RAM.
     - En `interpret_wmi_physical_memory` (`241-242`), portátiles con memoria soldada LPDDR4/5 expuesta como una sola fila SMBIOS se reportan como `1` canal aunque operen en doble/cuádruple canal.
- **Cómo explotarlo o en qué condiciones falla:**
  - En una estación con 2 × RTX 3090/4090, SpeedIA solo muestra una GPU desde DXGI.
  - En equipos Windows con el servicio `Winmgmt` (WMI) lento o bloqueado, abrir la app o cambiar de modelo/perfil bloquea el hilo hasta el timeout de WMI (minutos).
  - En un equipo solo-CPU cuya compilación de `llama.cpp` imprima `warning: ...` en `--list-devices`, el autotuner intenta probar capas `-ngl`.
- **Recomendación concreta:**
  - Usar `(desc.AdapterLuid.HighPart, desc.AdapterLuid.LowPart)` en `seen` dentro de `query_system_gpus()`.
  - Cachear en un `OnceLock` (con timeout de espera acotado, p. ej. 2–3 s, usando un canal `mpsc::recv_timeout`) el resultado de `query_ram_hardware_details()`, ya que los módulos DIMM no cambian en caliente.
  - En `parse_llama_list_devices`, exigir que el identificador antes de `:` corresponda a un prefijo de backend conocido seguido de dígitos (p. ej. `CUDA0`, `Vulkan0`, `Metal0`, `ROCm0`, `SYCL0`, `OpenCL0`, `RPC0`, `BLAS0`), ignorando líneas `warning:`/`error:`/`info:`.
  - Comprobar patrones de APU (`vega 3/6/7/8/10/11`, `rx vega 8`, etc.) antes de `rx ` en `classify_gpu_kind`, y evitar inferir `1` canal automáticamente cuando `memory_type` es `LPDDR*`.

---

### [H3-11] Auditoría de todos los bloques `unsafe` del repositorio: seguridad de memoria y COM verificada, con observaciones menores

- **Severidad:** Informativa
- **Archivo y línea:**
  - `crates/speedia-engine/src/job_object.rs:58-59`, `65-67`, `74`, `83-90`, `95` (6 `unsafe` en producción)
  - `crates/speedia-platform/src/windows.rs:316-318`, `397`, `404`, `421`, `428`, `450`, `455`, `483`, `531`, `541`, `548` (11 llamadas/bloques `unsafe` en producción)
  - `crates/speedia-engine/tests/bench_integration.rs:114`, `211`, `243`, `269`, `298` (5 `unsafe` solo en tests)
- **Qué ocurre y evidencia:**
  Se inspeccionó la totalidad de ocurrencias de `unsafe` del repositorio:
  - **Sin vulnerabilidades de seguridad de memoria ni UB en producción:**
    - `job_object.rs`: `SendHandle` envuelve un `HANDLE` privado sin mutabilidad interior ni exposición de copia, por lo que `unsafe impl Send`/`Sync` es correcto y `CloseHandle` se invoca una única vez en `Drop`. `SetInformationJobObject` recibe puntero y tamaño exactos de `JOBOBJECT_EXTENDED_LIMIT_INFORMATION`. `AssignProcessToJobObject` utiliza el handle prestado de `&Child` durante la llamada sin tomar propiedad.
    - `windows.rs`: `OpenProcess` envuelve de inmediato el `HANDLE` en `OwnedHandle` (RAII `CloseHandle` en `Drop`); `GetExitCodeProcess` y `GetSystemPowerStatus` escriben en variables locales válidas en pila; `CreateDXGIFactory1` / `EnumAdapters1` / `GetDesc1` emplean interfaces COM gestionadas de `windows 0.62` (conteo de referencias automático en `Drop`) y `CreateDXGIFactory1` no requiere `CoInitializeEx`; `&desc.Description[..name_len]` está acotado al array `[u16; 128]`.
    - `tests/bench_integration.rs`: las llamadas `unsafe` a `std::env::set_var`/`remove_var` (Rust 2024) están serializadas mediante `ENV_MUTEX`, y por el orden inverso de `Drop` en Rust `_reset` se ejecuta antes de liberar `_lock`.
  - **Observaciones menores de higiene:**
    - En `windows.rs:541-545`, `index += 1` no tiene cota defensiva y `Err(_)` agrupa `DXGI_ERROR_NOT_FOUND` con otros posibles errores `HRESULT`.
    - En `job_object.rs:88`, `size_of::<...>() as u32` es seguro por tamaño conocido en compilación, pero puede expresarse como constante comprobada (`const`).
    - En `tests/bench_integration.rs`, si un test falla con pánico bajo `ENV_MUTEX`, el mutex queda envenenado y hace fallar el otro test; pasar configuración mediante argumentos/entorno por subproceso evitaría `unsafe` incluso en tests.
  *(Los defectos funcionales de `OpenProcess`/`GetExitCodeProcess` y la ventana de carrera en asignación de Job Object ya se reportaron en `H-07` y `H-08`.)*
- **Cómo explotarlo o en qué condiciones falla:**
  No se identificaron condiciones de corrupción de memoria, *use-after-free*, *double-free* ni violación de reglas de apartamento COM en el código auditado.
- **Recomendación concreta:**
  Añadir cota defensiva en el bucle DXGI (p. ej. `for index in 0..64`), distinguir `DXGI_ERROR_NOT_FOUND` al terminar la enumeración y eliminar `std::env::set_var` en `bench_integration.rs` en favor de variables en el `Command` del subproceso (o `temp-env` / configuración por comando).

---

### [H3-12] Pánico por overflow en `Instant::now() + remaining_budget`, overflow en `(last_ok_ngl + ngl) / 2` y resultado de `cargo clippy`

- **Severidad:** Media
- **Archivo y línea:**
  - `crates/speedia-engine/src/bench.rs:364` (`Instant::now() + remaining_budget`)
  - `crates/speedia-core/src/tuner.rs:1261-1262`, `1757` (`(last_ok_ngl + ngl) / 2`), `2025` (`&profiles[0]`)
  - `src-tauri/src/lib.rs:1511-1514`, `1826` (`expect`)
  - `crates/speedia-cli/src/main.rs:1649`
  - `crates/speedia-core/src/catalog.rs:110-111`, `crates/speedia-core/src/engine_config.rs:514-516`, `crates/speedia-core/src/gguf.rs:962` (`expect`)
- **Qué ocurre y evidencia:**
  *(Complementa `H-13`, que reportó el underflow `Instant::now() - Duration::from_secs(10)` en `manager.rs`.)*
  1. **Pánico por overflow en `Instant::now() + remaining_budget` (`bench.rs:364`):**
     Ni `TunerOptions` (`tuner.rs:1261`), ni `start_autotune` (`src-tauri/src/lib.rs:1511-1514`), ni `speedia-cli bench --budget-secs` (`main.rs:1649`) imponen cota máxima a `time_budget_secs` (solo `.max(5)`). Si `remaining_budget` es suficientemente grande (p. ej. `u64::MAX` segundos), `Instant::now() + remaining_budget` entra en **pánico** (*"overflow when adding duration to instant"*). En la app Tauri, combinado con `H-12` (ausencia de guardia RAII en el hilo de `start_autotune`), ese pánico bloquea permanentemente al autotuner en `Running`.
  2. **Overflow aritmético en `(last_ok_ngl + ngl) / 2` (`tuner.rs:1757`):**
     En el backoff de `GpuLayers`, la suma `last_ok_ngl + ngl` en `u32` puede desbordar si un `.gguf` declara `n_layer` cercano a `u32::MAX` (pánico en debug, wrap-around en release).
  3. **Resultado exacto de `cargo clippy --workspace --lib --bins -- -W clippy::unwrap_used -W clippy::expect_used -W clippy::indexing_slicing` (ejecutado sobre código no-test):**
     - **`clippy::unwrap_used`: 0 avisos** en todo el workspace (ningún `.unwrap()` en rutas de producción).
     - **`clippy::expect_used`: 4 avisos:**
       - `crates/speedia-core/src/catalog.rs:110`: `ParamCatalog::from_json_str(PARAM_CATALOG_JSON).expect(...)` (JSON embebido verificado por test).
       - `crates/speedia-core/src/engine_config.rs:514`: `catalog.get(param_id).expect(...)` (IDs fijos de `build_command`, frágil si el catálogo cambia).
       - `crates/speedia-core/src/gguf.rs:962`: `GgufFixtureBuilder::build()` contiene `.expect("write to Vec never fails")` y está compilado en la librería pública no-test (debería estar bajo `#[cfg(any(test, feature = "test-util"))]`).
       - `src-tauri/src/lib.rs:1826`: `tauri::Builder::default()...build(...).expect("error while building SpeedIA")` (arranque principal).
     - **`clippy::indexing_slicing`: 29 avisos** (`24` en `speedia-core`, `1` en `speedia-platform`, `4` en `speedia-engine`) y **`clippy::string_slice`: 9 avisos** dentro del alcance de esta pasada (`engine_config.rs:250`, `hardware.rs:494, 498`, `tuner.rs:497`, `windows.rs:48, 51, 53, 63, 66`). Se revisó manualmente cada aviso: todos mantienen invariantes locales válidos actualmente (`windows(2)`, `min(buf.len())`, límites ASCII de 1 byte o `is_char_boundary`), salvo la fragilidad estructural de `tuner.rs:2025` (`&profiles[0]`) y `manager.rs:290` (`&built.args[1..]`), que dependen de invariantes de funciones externas.
- **Cómo explotarlo o en qué condiciones falla:**
  Ejecutar `speedia-cli bench <modelo.gguf> --budget-secs 18446744073709551615` (o invocar `start_autotune` con `time_budget_secs` cercano a `u64::MAX`) provoca pánico inmediato en `bench.rs:364`.
- **Recomendación concreta:**
  - Acotar `time_budget_secs` (p. ej. `.clamp(5, 86_400)`) y sustituir `Instant::now() + remaining_budget` por `Instant::now().checked_add(remaining_budget)` con fallback seguro en `bench.rs:364`.
  - Sustituir `(last_ok_ngl + ngl) / 2` por `last_ok_ngl.midpoint(ngl)` (o `last_ok_ngl + (ngl - last_ok_ngl) / 2`).
  - Reemplazar `&profiles[0]` (`tuner.rs:2025`) y `&built.args[1..]` (`manager.rs:290`) por `.first()`/`.get(1..)`, restringir `GgufFixtureBuilder` a `#[cfg(any(test, feature = "test-fixtures"))]`, y activar `unwrap_used` como lint permanente en CI.

---

### [H3-13] Brechas críticas de cobertura de pruebas en módulos sensibles y ausencia total de pruebas de componentes UI

- **Severidad:** Media
- **Archivo y línea:**
  - `crates/speedia-core/src/gguf.rs:1012-1099`, `crates/speedia-core/tests/gguf_fixtures.rs` (5 tests)
  - `crates/speedia-core/src/planner.rs:915-1228` (7 tests)
  - `crates/speedia-core/src/tuner.rs:2547-3042`, `crates/speedia-engine/tests/bench_integration.rs` (8 tests)
  - `crates/speedia-engine/src/discovery.rs:295-360`, `crates/speedia-cli/src/main.rs` (1 test CLI)
  - `ui/src/**/*.test.ts` (10 tests en 4 archivos de utilidades; 0 tests de componentes)
- **Qué ocurre y evidencia:**
  El repositorio cuenta con 95 pruebas Rust (listadas mediante `cargo test --workspace -- --list`) y 10 pruebas Vitest (ejecutadas en verde), pero la cobertura se concentra en escenarios nominales y deja sin probar las rutas más propensas a fallos y ataques:
  1. **Lector GGUF:** `GgufFixtureBuilder` solo genera 4 de los 13 tipos GGUF (`U32`, `String`, `U32Array`, `StringArray`). No hay pruebas para tipos `U8`/`I8`/`U16`/`I16`/`I32`/`F32`/`BOOL`/`U64`/`I64`/`F64`, versión 2, UTF-8 inválido, valores cero o `u32::MAX`, límites `MAX_KV_COUNT`/`MAX_STRING_LEN`/`MAX_ARRAY_LEN`, arrays anidados (`H3-01`), ni inferencia por nombre de archivo (`from_filename_hint`).
  2. **Planificador de memoria:** Sin pruebas para RAM desconocida/`0`, offload 100 % GPU con RAM ajustada (`H3-03`), `sliding_window` en `plan_memory`, MoE en solo-CPU vs GPU con `cpu_moe` (`H3-04`), cuantizaciones `Unknown`, `FitStatus::FitsTight`, valores extremos de `n_layer`/`context_length` (`H3-02`), ni `compare_kv_estimate` con `0`/extremos.
  3. **Autotuner:** Sin pruebas para la frontera exacta del 3 % (p. ej. +2.9 % vs +3.0 %), deriva acumulativa de `tg`/`pp`, clasificación `RejectedNoise` vs `RejectedSlower`, salida JSONL (`H3-05`), OOM en Baseline con `gpu_layers = None` u OOM en el ensayo de backoff (`H3-06`), `budget_exhausted`, colisiones de caché por backend (`H3-07`) ni modelos MoE (`H3-05`).
  4. **Archivos de estado y detectores:** Sin pruebas de lectura/escritura en disco para `save_settings`/`load_settings`, sin pruebas de corrupción/truncamiento/tamaño excesivo para `engine.json`, `profiles.json`, `bench_cache.json` y `tuner_checkpoint.json` (`H3-08`), y sin pruebas de deduplicación multi-GPU ni líneas de advertencia en `parse_llama_list_devices` (`H3-10`).
  5. **CLI e Interfaz (`ui/`):** `speedia-cli` solo tiene 1 test de parseo de flags `clap` (ningún subcomando probado de extremo a extremo). En `ui/`, las 10 pruebas Vitest cubren únicamente funciones puras (`format`, `profiles`, `tuner`, `i18n`): hay **0 pruebas de componentes React**, flujos de usuario, navegación por teclado o accesibilidad automatizada.
- **Cómo explotarlo o en qué condiciones falla:**
  La ausencia de pruebas de casos límite permitió que defectos directamente reproducibles como `H3-01` (stack overflow), `H3-02` (hang CPU), `H3-03` (falso `DoesNotFit`), `H3-05` (JSONL roto y `cpu_moe` omitido) y `H3-12` (pánico de `Instant`) pasasen todos los checks de CI en verde.
- **Recomendación concreta:**
  - Añadir pruebas unitarias de regresión y casos límite para cada defecto `H3-01` a `H3-12`, además de un target de fuzzing (`cargo-fuzz`) para `parse_gguf_metadata`, `parse_llama_bench_json` y `parse_llama_list_devices`.
  - Incorporar `@testing-library/react` + `jsdom` (y `vitest-axe`) en `ui/` para cubrir los flujos de `SimpleModePanel`, `AdvancedParamsPanel`, `TunerPanel` y la accesibilidad por teclado/ARIA.

---

### [H3-14] Deficiencias de accesibilidad en la interfaz: contraste bajo WCAG AA, patrón ARIA de teclado incompleto, `html[lang]` fijo y etiquetas duplicadas

- **Severidad:** Media
- **Archivo y línea:**
  - `ui/src/App.css:6`, `85-91`, `257-270`, `657-665`, `762-765`
  - `ui/index.html:2`, `6`
  - `ui/src/App.tsx:461-464`
  - `ui/src/components/SimpleModePanel.tsx:429-486`, `632`, `685`
  - `ui/src/components/AdvancedParamsPanel.tsx:427-454`, `535`
  - `ui/src/components/TunerPanel.tsx:79-84`, `404`
- **Qué ocurre y evidencia:**
  1. **Contraste insuficiente según WCAG 2.1 AA (verificado por cálculo exacto de luminancia relativa):**
     - `.badge-err` (`#f85149` sobre `rgba(248, 81, 73, 0.16)`): **4.28:1** sobre `--surface` (`#161b22`) y **3.95:1** sobre `--surface-alt` (`#1c222b`), por debajo del mínimo **4.5:1** para texto normal (`0.78rem` ≈ 12.5 px).
     - `.badge-ok` dentro de `.profile-card-active` (`SimpleModePanel.tsx:447, 456`): **4.15:1** (< 4.5:1).
     - `.catalog-param-unsupported` (`App.css:762-765`, `opacity: 0.75`): el texto descriptivo (`--muted`) cae a **4.32:1** (< 4.5:1).
     - Bordes de campos y botones (`--border: #30363d`): **1.55:1** sobre `--bg` (`#0d1117`), **1.42:1** sobre `--surface` y **1.31:1** sobre `--surface-alt`, por debajo del **3:1** de WCAG 2.1 SC 1.4.11 (*Non-text Contrast*) para controles interactivos.
  2. **Teclado y gestión de foco:**
     - `SimpleModePanel.tsx:429-486` usa `role="radiogroup"` y `<button role="radio" aria-checked={selected}>`, pero no implementa navegación con flechas (`ArrowLeft`/`ArrowRight`/`ArrowUp`/`ArrowDown`) ni `tabIndex` rotatorio exigidos por el patrón WAI-ARIA Radio Group.
     - `App.css:85-91` no define `:focus-visible` para `<input type="checkbox">` (foco nativo poco visible en tema oscuro), y las cajas desplazables (`.log-viewer`, `.command-box`, `.dry-run-log`) carecen de `tabIndex={0}` para permitir desplazamiento por teclado.
     - `TunerPanel.tsx:404` aplica la clase `.table-scroll`, inexistente en `App.css` (donde solo existe `.diff-table-wrap`), impidiendo el scroll horizontal correcto de la tabla de trials en ventanas estrechas.
  3. **Semántica HTML y lectores de pantalla:**
     - `ui/index.html:2` fija `<html lang="en">` y `App.tsx` nunca sincroniza `document.documentElement.lang` ni `document.title` al iniciar en español o cambiar de idioma (incumple WCAG 2.1 SC 3.1.1).
     - `AdvancedParamsPanel.tsx:427-454` vincula **dos `<label>`** al mismo `<input id={inputId}>` en los parámetros booleanos (`no_mmap`, `mlock`, `cpu_moe`), y ninguna descripción `<p className="note-muted">` (`535`) usa `aria-describedby`.
     - En modo Avanzado (`compact = false`), `TunerPanel.tsx:79` renderiza `<h3>` como título de tarjeta principal, saltando el nivel `<h2>` (`h1` -> `h3` -> `h4`).
- **Cómo explotarlo o en qué condiciones falla:**
  Personas usuarias de lectores de pantalla en español escuchan toda la interfaz con pronunciación inglesa; usuarios solo-teclado no pueden desplazar los logs ni usar flechas en el grupo de perfiles anunciado como *radio group*; y usuarios con baja visión tienen dificultad para distinguir límites de inputs/selects y etiquetas rojas/deshabilitadas.
- **Recomendación concreta:**
  - Ajustar `--err` (p. ej. `#ff7b72` -> >5.5:1 sobre `--err-bg`), `--ok` sobre tarjeta activa y el contraste de bordes de controles (`#6e7681` o superior sobre `#0d1117`/`#161b22` para alcanzar >= 3:1), y evitar `opacity: 0.75` sobre texto en `.catalog-param-unsupported`.
  - Implementar navegación con teclas de flecha + roving `tabIndex` en el `radiogroup` (o cambiar a grupo de botones con `aria-pressed`), añadir `input[type="checkbox"]:focus-visible`, agregar `tabIndex={0}` + `aria-label` a las áreas desplazables y usar `.diff-table-wrap` en `TunerPanel.tsx:404`.
  - Sincronizar `document.documentElement.lang = currentLang` y `document.title` en un `useEffect`, eliminar el `<label>` duplicado en booleanos de `AdvancedParamsPanel` enlazando las descripciones con `aria-describedby`, y usar `<h2>` en `TunerPanel` cuando `compact === false`.

---

### [H3-15] Textos en inglés sin localizar visibles en modo español y redacción invertida en la nota de `mlock`

- **Severidad:** Baja
- **Archivo y línea:**
  - `ui/src/i18n/locales/en.json:328`, `ui/src/i18n/locales/es.json:328`, `crates/speedia-core/src/heuristics.rs:248`
  - `ui/src/App.tsx:480, 698, 718, 963, 1270, 1617`
  - `ui/src/components/TunerPanel.tsx:274, 324, 351, 382, 418`
  - `ui/src/components/SystemSafetyPanel.tsx:29-30, 270`
  - `ui/src/components/SimpleModePanel.tsx:643`, `ui/src/components/AdvancedParamsPanel.tsx:573`
  - `ui/src/utils/format.ts:45-47`
- **Qué ocurre y evidencia:**
  1. **Paridad `en.json` / `es.json` correcta en archivo, pero rota en tiempo de ejecución por cadenas en inglés generadas en Rust y TSX:**
     Las 327 claves y sus placeholders `{{...}}` coinciden exactamente entre `en.json` y `es.json`. Sin embargo, la interfaz renderiza directamente en inglés las siguientes cadenas cuando el idioma activo es español:
     - `hardware.gpu_detection_note` (`hardware.rs:132-137`, `App.tsx:1270`).
     - `plan.alternatives[*].label` (`planner.rs:650, 686, 706, 739, 781`, `App.tsx:1617`).
     - `tuner.progress.current_candidate_label`, `report.warnings`, `report.alternatives[*].label`, `report.trials[*].candidate_label` (`tuner.rs`, `src-tauri/src/lib.rs:1554`, `TunerPanel.tsx:274, 324, 382, 418`) y `"tok/s · pp "` (`TunerPanel.tsx:351`).
     - `omitted_flags[*].reason` (`engine_config.rs:379, 392, 550, 568`, `SimpleModePanel.tsx:643`, `AdvancedParamsPanel.tsx:573`).
     - `restored_actions[*].summary` (`App.tsx:963`), `dry_run_log[*].description` (`SystemSafetyPanel.tsx:270`), y las prioridades crudas `entry.action.original_priority`/`target_priority` (`"above_normal"`, `"high"`) en `SystemSafetyPanel.tsx:29-30`.
     - `"UNKNOWN"` en `ui/src/utils/format.ts:45-47`, los nombres de filtros de diálogo (`"GGUF Models"`, `"SpeedIA Profile JSON"` en `App.tsx:480, 698, 718`) y el `<title>` de la ventana (`ui/index.html:6`).
  2. **Error de significado en `memory_lock_skipped_tight` (`en.json:328`, `es.json:328`, `heuristics.rs:248`):**
     El texto dice `"RAM headroom is below 70%"` / `"la holgura en RAM es menor al 70 %"`, cuando la condición en `planner.rs:276` es `required_bytes <= 0.70 * available_ram` (se omite cuando el consumo supera el 70 % de la RAM disponible, es decir, cuando la **holgura es menor al 30 %**).
- **Cómo explotarlo o en qué condiciones falla:**
  Al cambiar la app a español, secciones enteras del Planificador, Autoajuste y Seguridad del Sistema muestran mezcla de español e inglés, y la explicación de por qué se omitió `--mlock` confunde al usuario sobre el margen de RAM requerido.
- **Recomendación concreta:**
  - Emitir códigos estructurados + datos (al igual que ya hacen `PlanWarningCode`, `SafetyWarningCode` y `HeuristicNoteCode`) para alternativas del planificador/tuner, advertencias del tuner, acciones restauradas y motivos de flags omitidos, traduciéndolos en `ui/src/i18n/`.
  - Traducir `original_priority`/`target_priority` mediante ``t(`safety.priority.${...}`)``, localizar `formatQuantization` y los filtros de diálogo, y corregir la redacción de `memory_lock_skipped_tight` a `"required RAM exceeds 70% of available RAM (headroom below 30%)"` / `"el uso supera el 70 % de la RAM disponible (holgura menor al 30 %)"`.

---

## 3. Evaluación de invariantes aplicables (Sección 7: Invariantes 8, 10 y 11)

| # | Invariante | Estado (Pasada 3) | Justificación y evidencia |
| --- | --- | --- | --- |
| 8 | **Entradas no confiables** (GGUF, perfiles importados, respuestas de red y archivos de estado/journal se validan antes de usarse) | **Se incumple** | En el alcance de la Pasada 3: el lector GGUF no acota la profundidad de arrays anidados (stack overflow), retiene claves/cadenas de hasta 16 MiB sin validar arquitectura ni tipo en `raw_entries` y no valida cotas superiores de hiperparámetros (`H3-01`, `H3-02`). Los archivos de estado `bench_cache.json`, `tuner_checkpoint.json`, `engine.json`, `profiles.json` y los perfiles importados se leen sin límite de tamaño; `bench_cache.json` y `tuner_checkpoint.json` no validan `EngineConfig`/`Profile` ni valores numéricos positivos/finitos; `engine.json` no valida host loopback ni `port > 0`; y `profiles.json` no valida unicidad de IDs (`H3-08`, complementando `H-01` y `H-07`). |
| 10 | **Degradación segura** (fallos de detectores/estado continúan con "desconocido" y avisan; no hacen panic ni dejan el sistema a medias) | **Se incumple** | La detección de hardware (`detect_hardware`) sí envuelve correctamente CPU, RAM, WMI, DXGI, SO y energía en `Detected<T>` sin pánico y degrada a `Unknown`, y no existe ningún `.unwrap()` en producción. Sin embargo, la invariante se incumple por: abort por *stack overflow* en GGUF con arrays anidados (`H3-01`); pánico por overflow en `Instant::now() + remaining_budget` (`H3-12`, sumado a `H-13`); overflow aritmético en `(last_ok_ngl + ngl) / 2` (`H3-12`); reseteo y sobrescritura silenciosa sin aviso cuando `engine.json` o `bench_cache.json` se corrompen (`H3-08`, `H3-09`); bloqueo completo del lanzamiento incluso de perfiles integrados cuando `profiles.json` está corrupto (`H3-08`); y posible bloqueo prolongado sin timeout si WMI (`Winmgmt`) no responde (`H3-10`). |
| 11 | **Un motor activo a la vez** (no se acumulan varios modelos cargados) | **Se incumple** | Además de lo documentado en la Pasada 1 (`H-03`, `H-04` sobre `EngineManager` y GUI), en el alcance de la Pasada 3: `speedia-cli bench` (`crates/speedia-cli/src/main.rs:1621-1742`) ejecuta `llama-bench` sin comprobar ni detener ningún `llama-server` ni otro proceso de benchmark en curso, y comparte `bench_cache.json.tmp` / `tuner_checkpoint.json.tmp` sin bloqueo (`H3-09`), permitiendo cargar varios modelos simultáneamente en RAM/VRAM. Además, el pánico en `Instant::now() + remaining_budget` (`H3-12`) dentro del hilo de `start_autotune` (junto con `H-12`) puede dejar el estado de exclusión del tuner atascado permanentemente en `Running`. |

---

## 4. Qué hace el código que `CONTEXTO_AUDITORIA_SpeedIA.md` no menciona

En el alcance auditado en la Pasada 3 (sin repetir los puntos ya listados en la Pasada 1):

1. **Huella `fast_hash` de GGUF dependiente de `mtime` (`gguf.rs:533-581`):** `compute_fast_hash` incluye `modified_secs` junto al tamaño del archivo y los primeros 4 MiB, por lo que copiar o mover un modelo alterando su fecha de modificación invalida su entrada en `bench_cache.json`.
2. **Inferencia de cuantización por nombre de archivo (`gguf.rs:133-174, 516-523`):** Cuando `general.file_type` no está presente en los metadatos GGUF, el lector deduce `QuantizationType` buscando patrones en el nombre del archivo.
3. **Detección heurística de CPUs móviles, carga extendida y detección de *throttling* térmico en el autotuner (`tuner.rs:464-468, 511-561`):** El autotuner incrementa automáticamente `-p`/`-n` en batería o en CPUs con sufijos `U`/`P`/`H`/`HS`/`HX` sin GPU dedicada, y marca `throttling_detected` si la última repetición de `tg` cae >10 % respecto a la primera.
4. **Generación automática de proyecciones estimadas (`EstimatedAlternative`) y recálculo de los 3 perfiles desde un único descenso de coordenadas (`tuner.rs:2120-2484`):** Al concluir el benchmark, el tuner sintetiza proyecciones de otras cuantizaciones (con factores fijos de escalado `0.78` en `tg` y `0.45` en `pp`) e hidrata los 3 perfiles integrados, incluyendo la búsqueda `find_for_environment` que ignora `allow_kv_quality_loss` al hidratar perfiles en la GUI (`src-tauri/src/lib.rs:1312-1313`).
5. **Detección de conjuntos de instrucciones SIMD, velocidad/canales/DDR de RAM vía WMI y fusión con `llama-server --list-devices` (`speedia-platform/src/hardware.rs:85-140, 177-222`, `windows.rs:494-596`):** Esta detección completa (incluyendo hilo WMI + enumeración DXGI) se re-ejecuta de forma no cacheada cada vez que la UI consulta perfiles, planifica un modelo o consulta el estado del autotuner.
6. **Fallback al 50 % de RAM total si `available_bytes` es desconocido y doble aplicación de `os_reserve` + margen del 90 % (`planner.rs:235-242, 484-488`):** El documento menciona el planificador pero no detalla que `os_reserve` se suma dentro de `ram_required` contra el 90 % de la RAM disponible.
7. **Esquema dual aceptado en `engine.json` (`discovery.rs:106-107`):** `load_settings` acepta tanto `speedia.engine_settings.v1` como `speedia.engine_config.v1`.
8. **`GgufFixtureBuilder` compilado en la librería pública de producción (`gguf.rs:892-1010`):** El generador binario de fixtures GGUF para pruebas está expuesto públicamente fuera de `#[cfg(test)]`.

---

## 5. Limitaciones de verificación en esta pasada

- **Sin modificación de código ni pruebas destructivas en el host:** Toda la auditoría se realizó mediante análisis estático completo sobre el commit `5e36408c4c4ab45e3c4e0c62c0c65e7299c8c4ee`, inspección del código fuente de la dependencia local `wmi 0.18.4` en caché de Cargo, cálculo exacto de contraste WCAG 2.1 y paridad i18n, y ejecución no destructiva de `cargo clippy --workspace --lib --bins -- -W clippy::unwrap_used -W clippy::expect_used -W clippy::indexing_slicing`, `cargo clippy --workspace --lib --bins -- -W clippy::string_slice`, listado de tests (`cargo test --workspace -- --list`) y pruebas de interfaz (`npm run test` en `ui/`).
- **Hardware y binarios no ejercitados en vivo:** Tal como indica la sección 12 de `CONTEXTO_AUDITORIA_SpeedIA.md`, no se ejecutó el autotuner contra un `llama-bench` real con un modelo `.gguf` real (ni sobre un sistema multi-GPU real o con servicio WMI degradado), por lo que los hallazgos sobre modelos MoE, GGUF multiparte, salida JSONL real, multi-GPU DXGI y comportamiento en lector de pantalla se fundamentan en la inspección exacta del código fuente y las especificaciones documentadas de GGUF, `llama.cpp`, DXGI, WMI y WCAG 2.1 / WAI-ARIA.
