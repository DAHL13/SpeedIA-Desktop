# SpeedIA — Parameter Glossary

> **Auto-generated from [`crates/speedia-core/data/param_catalog.json`](../crates/speedia-core/data/param_catalog.json).** Do not edit by hand — regenerate with `cargo run -p speedia-cli -- catalog --markdown > docs/PARAMETERS.md` (verified automatically by `speedia-core` tests).

- **Schema:** `speedia.param_catalog.v1`
- **Total parameters:** 19 (16 editable in Advanced Mode, 3 internal/runtime-managed)
- **Runtime flag compatibility:** SpeedIA inspects `llama-server --help` and `llama-bench --help` at runtime. If a flag is absent on the installed `llama.cpp` build, SpeedIA omits or adapts it (for example `-lm` replacing `--no-mmap`/`--mlock`) and displays a warning.

## Risk Levels

| Risk | Meaning |
| --- | --- |
| `safe` | Safe to tune on any system without degrading output quality. |
| `advanced` | Memory, offload, or hardware-specific tuning; may increase load time or fail if memory is tight. |
| `may_reduce_quality` | Quantizes internal KV cache states to save memory at a possible minor accuracy trade-off. |

## Compute & Offload

### `-t` — CPU Threads / Hilos de CPU

| Property | Value |
| --- | --- |
| Internal ID | `threads` |
| Primary flag & aliases | `-t`, `--threads` |
| Type / Nullable | `integer` / `true` |
| Range / Options | `1..=256` (step `1`) |
| Default | `null` (auto) |
| Risk level | `safe` |
| Benchmarked by autotuner | `true` |
| Editable in Advanced Mode | `true` |

- **EN:** Number of CPU threads used during token generation. Leave empty for llama.cpp automatic selection.
- **ES:** Número de hilos de CPU usados durante la generación de tokens. Déjalo vacío para selección automática de llama.cpp.

### `-ngl` — GPU Layers / Capas en GPU

| Property | Value |
| --- | --- |
| Internal ID | `gpu_layers` |
| Primary flag & aliases | `-ngl`, `--gpu-layers`, `--n-gpu-layers` |
| Type / Nullable | `integer` / `true` |
| Range / Options | `0..=999` (step `1`) |
| Default | `null` (auto) |
| Risk level | `safe` |
| Benchmarked by autotuner | `true` |
| Editable in Advanced Mode | `true` |

- **EN:** Maximum number of model layers offloaded to GPU VRAM. Leave empty for automatic GPU offloading.
- **ES:** Número máximo de capas del modelo cargadas en la VRAM de la GPU. Déjalo vacío para reparto automático.

### `--no-op-offload` — Disable Host Op Offload (--no-op-offload) / Desactivar descarga de ops a GPU (--no-op-offload)

| Property | Value |
| --- | --- |
| Internal ID | `no_op_offload` |
| Primary flag & aliases | `--no-op-offload`, `-nopo` |
| Type / Nullable | `boolean` / `false` |
| Range / Options | — |
| Default | `false` |
| Risk level | `advanced` |
| Benchmarked by autotuner | `true` |
| Editable in Advanced Mode | `true` |

- **EN:** Prevents llama.cpp from offloading large host tensor operations to the GPU when running weights on CPU (-ngl 0).
- **ES:** Evita que llama.cpp descargue operaciones grandes de tensores a la GPU cuando los pesos corren en CPU (-ngl 0).

### `-b` — Logical Batch Size / Tamaño de lote lógico (batch)

| Property | Value |
| --- | --- |
| Internal ID | `batch_size` |
| Primary flag & aliases | `-b`, `--batch-size` |
| Type / Nullable | `integer` / `true` |
| Range / Options | `1..=16384` (step `128`) |
| Default | `null` (auto) |
| Risk level | `safe` |
| Benchmarked by autotuner | `true` |
| Editable in Advanced Mode | `true` |

- **EN:** Logical maximum batch size for prompt processing. Higher values speed up prompt ingestion at modest memory cost.
- **ES:** Tamaño máximo de lote lógico para procesar el prompt. Valores mayores aceleran la lectura del prompt usando algo más de memoria.

### `-ub` — Physical Micro-Batch Size / Tamaño de microlote físico (ubatch)

| Property | Value |
| --- | --- |
| Internal ID | `ubatch_size` |
| Primary flag & aliases | `-ub`, `--ubatch-size` |
| Type / Nullable | `integer` / `true` |
| Range / Options | `1..=8192` (step `64`) |
| Default | `null` (auto) |
| Risk level | `safe` |
| Benchmarked by autotuner | `true` |
| Editable in Advanced Mode | `true` |

- **EN:** Physical maximum micro-batch size evaluated at once by the compute backend.
- **ES:** Tamaño máximo del microlote físico evaluado a la vez por el backend de cómputo.

## Memory & Context

### `-c` — Context Window / Ventana de contexto

| Property | Value |
| --- | --- |
| Internal ID | `ctx_size` |
| Primary flag & aliases | `-c`, `--ctx-size` |
| Type / Nullable | `integer` / `true` |
| Range / Options | `128..=1048576` (step `128`) |
| Default | `null` (auto) |
| Risk level | `safe` |
| Benchmarked by autotuner | `true` |
| Editable in Advanced Mode | `true` |

- **EN:** Maximum prompt and conversation context length in tokens. Larger contexts require significantly more RAM/VRAM.
- **ES:** Longitud máxima del contexto en tokens. Contextos más grandes requieren bastante más RAM o VRAM.

### `--no-mmap` — Disable Memory Mapping (no-mmap) / Desactivar mmap (--no-mmap)

| Property | Value |
| --- | --- |
| Internal ID | `no_mmap` |
| Primary flag & aliases | `--no-mmap` |
| Type / Nullable | `boolean` / `false` |
| Range / Options | — |
| Default | `false` |
| Risk level | `advanced` |
| Benchmarked by autotuner | `false` |
| Editable in Advanced Mode | `true` |

- **EN:** Reads weights directly into RAM instead of memory-mapping the file. Adapts to -lm when required by newer llama.cpp builds.
- **ES:** Carga los pesos directamente en RAM en lugar de mapear el archivo. Se adapta a -lm en versiones recientes de llama.cpp.

### `--mlock` — Lock Model in RAM (mlock) / Fijar modelo en RAM (mlock)

| Property | Value |
| --- | --- |
| Internal ID | `mlock` |
| Primary flag & aliases | `--mlock` |
| Type / Nullable | `boolean` / `false` |
| Range / Options | — |
| Default | `false` |
| Risk level | `advanced` |
| Benchmarked by autotuner | `false` |
| Editable in Advanced Mode | `true` |

- **EN:** Prevents the OS from paging model weights to disk. Use only when the model fits with generous RAM headroom.
- **ES:** Evita que el sistema pagine los pesos del modelo al disco. Úsalo solo si el modelo cabe con holgura en RAM.

## Attention & KV Cache

### `-fa` — Flash Attention / Flash Attention

| Property | Value |
| --- | --- |
| Internal ID | `flash_attn` |
| Primary flag & aliases | `-fa`, `--flash-attn` |
| Type / Nullable | `enum` / `true` |
| Range / Options | `auto`, `on`, `off` |
| Default | `null` (auto) |
| Risk level | `safe` |
| Benchmarked by autotuner | `true` |
| Editable in Advanced Mode | `true` |

- **EN:** Enables fused Flash Attention kernels to speed up inference and reduce KV memory pressure when supported by the build.
- **ES:** Activa núcleos optimizados de Flash Attention para acelerar la inferencia y ahorrar memoria cuando la compilación lo soporta.

### `--cache-type-k` — KV Cache Type (K) / Tipo de caché KV (K)

| Property | Value |
| --- | --- |
| Internal ID | `cache_type_k` |
| Primary flag & aliases | `--cache-type-k`, `-ctk` |
| Type / Nullable | `enum` / `true` |
| Range / Options | `f16`, `q8_0`, `q4_0` |
| Default | `null` (auto) |
| Risk level | `may_reduce_quality` |
| Benchmarked by autotuner | `true` |
| Editable in Advanced Mode | `true` |

- **EN:** Data type for Key cache entries. Quantizing to q8_0 or q4_0 saves RAM/VRAM on long contexts but may slightly affect output quality.
- **ES:** Tipo de datos de la caché Key. Cuantizar a q8_0 o q4_0 ahorra memoria en contextos largos pero puede reducir ligeramente la calidad.

### `--cache-type-v` — KV Cache Type (V) / Tipo de caché KV (V)

| Property | Value |
| --- | --- |
| Internal ID | `cache_type_v` |
| Primary flag & aliases | `--cache-type-v`, `-ctv` |
| Type / Nullable | `enum` / `true` |
| Range / Options | `f16`, `q8_0`, `q4_0` |
| Default | `null` (auto) |
| Risk level | `may_reduce_quality` |
| Benchmarked by autotuner | `true` |
| Editable in Advanced Mode | `true` |

- **EN:** Data type for Value cache entries. Quantizing to q8_0 or q4_0 saves RAM/VRAM on long contexts but may affect accuracy.
- **ES:** Tipo de datos de la caché Value. Cuantizar a q8_0 o q4_0 ahorra memoria en contextos largos pero puede afectar la precisión.

## Mixture of Experts (MoE)

### `--cpu-moe` — Offload All MoE Experts to CPU / Mover todos los expertos MoE a CPU

| Property | Value |
| --- | --- |
| Internal ID | `cpu_moe` |
| Primary flag & aliases | `--cpu-moe`, `-cmoe` |
| Type / Nullable | `boolean` / `false` |
| Range / Options | — |
| Default | `false` |
| Risk level | `advanced` |
| Benchmarked by autotuner | `false` |
| Editable in Advanced Mode | `true` |

- **EN:** Keeps Mixture-of-Experts routed weights in system RAM while leaving shared attention layers on GPU.
- **ES:** Mantiene los pesos de expertos MoE en RAM del sistema mientras deja las capas de atención compartidas en la GPU.

### `--n-cpu-moe` — MoE Layers on CPU / Capas MoE en CPU

| Property | Value |
| --- | --- |
| Internal ID | `n_cpu_moe` |
| Primary flag & aliases | `--n-cpu-moe`, `-ncmoe` |
| Type / Nullable | `integer` / `true` |
| Range / Options | `0..=256` (step `1`) |
| Default | `null` (auto) |
| Risk level | `advanced` |
| Benchmarked by autotuner | `false` |
| Editable in Advanced Mode | `true` |

- **EN:** Keeps Mixture-of-Experts weights for the first N layers on CPU for fine-grained RAM/VRAM balancing.
- **ES:** Mantiene los pesos MoE de las primeras N capas en CPU para ajustar con precisión el reparto entre RAM y VRAM.

### `-ot` — Override Tensor Buffers / Reglas de tensores (-ot)

| Property | Value |
| --- | --- |
| Internal ID | `override_tensors` |
| Primary flag & aliases | `-ot`, `--override-tensor` |
| Type / Nullable | `string_list` / `false` |
| Range / Options | — |
| Default | `[]` |
| Risk level | `advanced` |
| Benchmarked by autotuner | `false` |
| Editable in Advanced Mode | `true` |

- **EN:** Comma-separated or line-separated tensor override expressions (for example: .ffn_.*_exps.=CPU).
- **ES:** Expresiones de asignación de tensores separadas por línea o coma (por ejemplo: .ffn_.*_exps.=CPU).

## Local Endpoint

### `--host` — Loopback Host / Host local (loopback)

| Property | Value |
| --- | --- |
| Internal ID | `host` |
| Primary flag & aliases | `--host` |
| Type / Nullable | `enum` / `false` |
| Range / Options | `127.0.0.1` |
| Default | `"127.0.0.1"` |
| Risk level | `safe` |
| Benchmarked by autotuner | `false` |
| Editable in Advanced Mode | `true` |

- **EN:** Local loopback interface where llama-server listens. SpeedIA enforces 127.0.0.1-only binding for privacy.
- **ES:** Interfaz local en la que escucha llama-server. SpeedIA restringe la escucha únicamente a 127.0.0.1 por seguridad.

### `--port` — TCP Port / Puerto TCP

| Property | Value |
| --- | --- |
| Internal ID | `port` |
| Primary flag & aliases | `--port` |
| Type / Nullable | `integer` / `false` |
| Range / Options | `1..=65535` (step `1`) |
| Default | `8080` |
| Risk level | `safe` |
| Benchmarked by autotuner | `false` |
| Editable in Advanced Mode | `true` |

- **EN:** Local TCP port exposed by llama-server on the loopback interface.
- **ES:** Puerto TCP local expuesto por llama-server en la interfaz loopback.

## Internal & Runtime-Managed

### `-m` — Model File / Archivo del modelo

| Property | Value |
| --- | --- |
| Internal ID | `model_path` |
| Primary flag & aliases | `-m`, `--model` |
| Type / Nullable | `string` / `false` |
| Range / Options | — |
| Default | `""` |
| Risk level | `safe` |
| Benchmarked by autotuner | `false` |
| Editable in Advanced Mode | `false` |

- **EN:** Path to the local GGUF model file passed to llama-server.
- **ES:** Ruta al archivo GGUF local pasado a llama-server.

### `-lm` — Model Load Mode / Modo de carga del modelo

| Property | Value |
| --- | --- |
| Internal ID | `load_mode` |
| Primary flag & aliases | `-lm`, `--load-mode` |
| Type / Nullable | `enum` / `true` |
| Range / Options | `auto`, `none`, `mmap`, `mlock`, `mmap+mlock` |
| Default | `"auto"` |
| Risk level | `advanced` |
| Benchmarked by autotuner | `false` |
| Editable in Advanced Mode | `false` |

- **EN:** Unified loading mode flag used by modern llama.cpp builds when --no-mmap and --mlock are replaced by -lm.
- **ES:** Flag unificado de modo de carga usado por compilaciones recientes de llama.cpp cuando -lm reemplaza a --no-mmap y --mlock.

### `--metrics` — Prometheus Metrics Endpoint / Endpoint de métricas Prometheus

| Property | Value |
| --- | --- |
| Internal ID | `metrics` |
| Primary flag & aliases | `--metrics` |
| Type / Nullable | `boolean` / `false` |
| Range / Options | — |
| Default | `false` |
| Risk level | `safe` |
| Benchmarked by autotuner | `false` |
| Editable in Advanced Mode | `false` |

- **EN:** Exposes local loopback /metrics telemetry on llama-server for live tokens/s monitoring when supported by the build.
- **ES:** Expone el endpoint local /metrics en llama-server para leer tokens/s en vivo cuando la compilación lo soporta.

