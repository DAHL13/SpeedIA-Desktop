# Reporte de pruebas: `llama.cpp` vainilla frente a SpeedIA

## 3.0 Portada y metadatos

| Campo | Valor |
| --- | --- |
| Fecha y hora de inicio y fin de las pruebas | `2026-12-11` — primera medición guardada en disco `13:17:18` (`datos/salidas/vainilla_ligero_1.md`); última evidencia recolectada `21:17:06` (`datos/salidas/postfix_dryrun_Llama-3.2-3B-Instruct-Q4_K_M.txt`) |
| Versión de SpeedIA probada (PRE-FIX) | `v0.1.1` (preparación de release en commit `a0b2914b77e189f6943fb85801e1553cd936e095`; `HEAD` probado PRE-FIX: `61d29b707e423cc5b067023d899b631c69c60f7f`, `2026-12-11 00:59:14 -0600`, `fix(ci): pass GH_REPO and --verify-tag in publish-release job`; fuente: `datos/salidas/entorno_y_git.txt`) |
| Versión con la corrección del bug (POST-FIX) | Commit `a0242ca1f9c7afcb311ec96c61ce55c91f60e62f` (`2026-12-11 20:40:16 -0600`) — `fix(cli): hydrate built-in profiles from bench_cache via shared engine helpers` (fuente: `datos/salidas/entorno_y_git.txt`) |
| Cómo se ejecutó SpeedIA | Desde el código fuente mediante `cargo run -p speedia-cli -- ...` (perfil `dev`, binario `target\debug\speedia-cli.exe`) en `C:\Users\<USER>\Documents\SpeedIA` |
| `llama.cpp` | `version: 1.1.1-dev (build 13091, commit 7c02357ab)`, compilado con `Clang 22.1.8 for Windows x86_64`; backends cargados: `Vulkan` (`ggml-vulkan.dll`), `CPU` (`ggml-cpu-haswell.dll`) y `RPC` (`ggml-rpc.dll`); ruta: `C:\Users\<USER>\AppData\Local\SpeedIA\SpeedIA\data\engines\llama.cpp\b13091-vulkan` (fuente: `datos/salidas/llama_version.txt`) |
| Equipo | CPU: `AMD Ryzen 5 7530U with Radeon Graphics` (6 núcleos físicos, 12 hilos lógicos); RAM: 32 GiB DDR4-3200 en doble canal (`2 × 17179869184 bytes`: `Samsung M471A2G43BB2-CWE` + `Ramaxel Technology RMSA3330MJ78HBF-3200`); GPU: integrada `AMD Radeon (TM) Graphics` (driver `31.0.21923.11000`, Vulkan `uma: 1`, `fp16: 1`, `bf16: 0`, `fp4: 0`, `matrix cores: none`); SO: `Microsoft Windows 11 Pro 10.0.26300` (build `26300`) (fuentes: `datos/salidas/entorno_y_git.txt`, `datos/salidas/llama_version.txt`) |
| Energía | Conectado a corriente alterna (`power_state: "ac"` en `datos/bench_cache.json`); plan de energía activo de Windows: `Equilibrado` (`381b4222-f694-41f0-9685-ff5bb260df2e`), sistema con Modern Standby sin plan *High Performance* (fuentes: `datos/salidas/entorno_y_git.txt`, `datos/salidas/postfix_dryrun_gpt-oss-20b-MXFP4.txt`). Modo de rendimiento de Windows en Configuración: no medido en archivo literal. |
| Estado inicial | En el autoajuste pesado (`datos/bench_cache.json`): RAM total `32045785088 bytes` (~29.85 GiB visibles al SO), RAM disponible `23548661760 bytes` (~21.93 GiB). Estado inicial exacto antes de las pruebas vainilla de las 13:17: no medido en archivo literal (en la sesión se verificó CPU < 5 % y cierre de aplicaciones pesadas, salvo el incidente documentado en `speedia_pesado_3.md`). |

---

## 3.1 Alcance y limitaciones

- **Todas las pruebas se hicieron únicamente con la línea de comandos (Windows PowerShell 5.1). La aplicación de escritorio de SpeedIA nunca se abrió.**
- Subcomandos de `speedia-cli` ejercitados durante la evaluación: `bench`, `profile list`, `run` (con `--dry-run` y ejecución real). Durante la verificación del parche POST-FIX, el agente de desarrollo validó además `profile export`, `profile list --json` y la suite completa del workspace (`cargo test --workspace`).
- **Lo que no se probó** (detallado en la sección 3.11): aplicación de escritorio Tauri, instaladores NSIS/MSI, modo portable, descarga/aceptación del motor desde interfaz, prueba cualitativa en chat web (`http://127.0.0.1:8080`), perfiles `builtin:long_context` y `builtin:lightweight` en servidor, servidor POST-FIX para el modelo ligero y ronda alternada térmica vainilla/SpeedIA/vainilla/SpeedIA de la sección 3.7.4.
- **Obtención de datos:** el usuario ejecutó los comandos en su equipo local y compartió salidas en texto, archivos recolectados (`evidencia_local.zip`) y 14 capturas de pantalla; el agente guió el procedimiento y diagnosticó el bug encontrado.
- **Limitación documental de la primera fase:** los archivos `llama-bench` de ambos modelos (`vainilla_*.md` y `speedia_*.md`) quedaron íntegros en disco, pero las salidas crudas de consola de `llama-server` vainilla (3B y 20B) y el log de `speedia-cli bench` para el modelo ligero 3B no se guardaron a archivo durante la sesión. Por ello, sus cifras de sesión previa se señalan explícitamente cuando se citan y no se fabrican filas individuales inventadas en `datos/resultados.csv`.

---

## 3.2 Resumen ejecutivo

En las pruebas independientes con `llama-bench`, SpeedIA **no produjo una mejora por encima del ruido** en el modelo ligero (`Llama-3.2-3B-Instruct-Q4_K_M`): las medianas cambiaron **+0.23 % en lectura (`pp512`)** y **+3.24 % en generación (`tg128`)**, por debajo del umbral de 5 % de ruido del manual (y +0.15 % / +1.65 % si se descarta la primera lectura en frío). En el modelo pesado (`gpt-oss-20b-MXFP4`), el autoajuste descubrió que desactivar la descarga a la GPU integrada (`-ngl 0`, ejecución en CPU) mejoró la generación en **+8.95 %** (`12.40` → `13.51 t/s` en medianas limpias), a costa de perder **-6.85 %** en lectura de prompt (`86.67` → `80.73 t/s`).

Según los umbrales de la sección 7.2 del manual (< 5 % ruido; 5–10 % marginal; > 10 % notorio; > 25 % muy notorio), el cambio en velocidad de generación con SpeedIA resulta **no significativo (ruido) en el modelo ligero** y **marginal positivo (+8.95 % en `llama-bench`, +6.67 % en servidor POST-FIX frente a la referencia vainilla de sesión) en el modelo pesado**, por lo que no alcanza todavía el umbral de "notorio" (> 10 %) y requeriría una ronda alternada térmica para confirmación definitiva. Donde SpeedIA sí mostró un beneficio práctico inmediato fue en la gestión de memoria del servidor (al limitar el contexto a `8192` en lugar del máximo del modelo) y en la detección automática de configuraciones no obvias como `-ngl 0` en un MoE sobre iGPU.

Problemas encontrados durante las pruebas:
- **P-01 (Alta — Corregido en `a0242ca`):** `speedia-cli` (`profile list`, `profile export` y `run`) ignoraba `bench_cache.json` y revertía siempre a heurística (`ngl=auto`), anulando `-ngl 0` en el servidor 20B PRE-FIX (`11.3 t/s`, -5.83 % frente a vainilla).
- **P-02 (Media — Pendiente):** El informe de `speedia-cli bench` reportó `+22.8% gen` frente a su propia heurística (`11.2 t/s`), lo que puede inducir a error frente a la mejora real sobre `llama.cpp` vainilla (`+8.95 %`).
- **P-03 (Media — Pendiente):** `bench_cache.json` solo conserva la entrada de `gpt-oss-20b`; el modelo ligero `3B` aparece como `source: heuristic` tras el parche.
- **P-04 (Media — Pendiente):** En servidor POST-FIX del 20B con `-ngl 0` y `-lm mlock`, el tiempo de carga subió de `5.76 s` a `27.80 s`, y el binario Vulkan siguió registrando hasta ~91–97 % de uso de GPU durante la evaluación de prompt.

### Tabla comparativa principal (`llama-bench`, verificación independiente)

| Modelo | Métrica | Vainilla (mediana) | SpeedIA (mediana, verificación con `llama-bench`) | Cambio % | ¿Más que el ruido? |
| --- | --- | ---: | ---: | ---: | --- |
| Ligero | pp512 | 126.19 | 126.48 | +0.23 % | No (< 5 %, ruido) |
| Ligero | tg128 | 19.75 | 20.39 | +3.24 % | No (< 5 %, ruido) |
| Pesado | pp512 | 86.67 | 80.73 | -6.85 % | Marginal negativo (5–10 %) |
| Pesado | tg128 | 12.40 | 13.51 | +8.95 % | Marginal positivo (5–10 %) |

*Fuentes:* `datos/salidas/vainilla_ligero_1.md` a `3.md`, `datos/salidas/speedia_ligero_1.md` a `3.md`, `datos/salidas/vainilla_pesado_1.md` a `3.md` y `datos/salidas/speedia_pesado_1.md`, `2.md` y `4.md` (se excluye `speedia_pesado_3.md` por contaminación confirmada al abrir una página web; con las 4 corridas incluidas, la mediana pesada sería `80.66 t/s` en `pp512` y `13.48 t/s` en `tg128`, cambios de `-6.94 %` y `+8.71 %`).

---

## 3.3 Modelos y archivos

Fuente: `datos/salidas/modelos_sha256.txt` y sección 3.3 de `MANUAL_PRUEBAS_SpeedIA.md`.

| Modelo | Archivo | Tamaño (bytes) | SHA-256 obtenido | Comparación con SHA-256 esperado | Ruta local |
| --- | --- | ---: | --- | --- | --- |
| Ligero (Llama 3.2 3B Instruct) | `Llama-3.2-3B-Instruct-Q4_K_M.gguf` | `2019377696` | `6C1A2B41161032677BE168D354123594C0E6E67D2B9227C84F296AD037C728FF` | **Coincide** con `6c1a2b41161032677be168d354123594c0e6e67d2b9227c84f296ad037c728ff` (manual §3.3) | `C:\Modelos\Llama-3.2-3B-Instruct-Q4_K_M.gguf` |
| Pesado (gpt-oss-20b) | `gpt-oss-20b-MXFP4.gguf` | `12109566624` | `27CD6C432C7672CB812A92F611CF3BA7BBC35928262BB1E1253FF4EE6AE35901` | **No medido / no verificado en evidencia recolectada** (el manual §3.3 no fija hash literal; remite a *Git LFS Details* de `ggml-org/gpt-oss-20b-GGUF`) | `C:\Modelos\gpt-oss-20b-MXFP4.gguf` |

---

## 3.4 Metodología realmente aplicada

### Orden cronológico ejecutado

1. **Preparación de entorno (2026-12-11, previo a 13:17):**
   - Variables de sesión en PowerShell:
     ```powershell
     $LLAMA  = "C:\Users\<USER>\AppData\Local\SpeedIA\SpeedIA\data\engines\llama.cpp\b13091-vulkan"
     $LIGERO = "C:\Modelos\Llama-3.2-3B-Instruct-Q4_K_M.gguf"
     $PESADO = "C:\Modelos\gpt-oss-20b-MXFP4.gguf"
     ```
   - Verificación de versión de `llama.cpp` (`datos/salidas/llama_version.txt`):
     ```powershell
     & "$LLAMA\llama-bench.exe" --version
     & "$LLAMA\llama-server.exe" --version
     ```
2. **Fase vainilla — Ligero `llama-bench` (13:17:18, 13:20:08, 13:22:56):** 3 repeticiones con pausas de ~2–3 minutos (`datos/salidas/vainilla_ligero_1.md` a `3.md`).
3. **Fase vainilla — Ligero `llama-server` (sesión previa, hora exacta no registrada en archivo):** arranque por defecto y script de 3 peticiones (sin archivo crudo guardado).
4. **Fase vainilla — Pesado `llama-bench` (13:36:14, 13:38:16, 13:39:42):** 3 repeticiones con pausas de ~1.5–2 minutos (`datos/salidas/vainilla_pesado_1.md` a `3.md`).
5. **Fase vainilla — Pesado `llama-server` (sesión previa, hora exacta no registrada en archivo):** arranque por defecto y script de 3 peticiones (sin archivo crudo guardado).
6. **Fase SpeedIA — Ligero autoajuste y verificación (14:07:42, 14:10:28, 14:12:04):** autoajuste `speedia-cli bench` (salida de consola no guardada) y 3 repeticiones independientes con `llama-bench` (`datos/salidas/speedia_ligero_1.md` a `3.md`), seguidas de servidor PRE-FIX con `builtin:fast` (3 pasadas visibles en `capturas/04_server_prefix_pesado_en_ejecucion.jpg` y `capturas/05_server_prefix_pesado_resultados.jpg`, transcritas en `datos/salidas/prefix_server_ligero_y_pesado.txt`).
7. **Fase SpeedIA — Pesado autoajuste (~19:25:45 a 19:45:42, duración `1197.86 s`):**
   ```powershell
   cargo run -p speedia-cli -- bench $PESADO --goal fast --n-prompt 512 --n-gen 128 --repetitions 3 --no-cache --budget-secs 1200
   ```
   Evidencia: `capturas/01_speedia_bench_pesado.png`, `datos/salidas/speedia_bench_pesado.txt` y `datos/bench_cache.json`.
8. **Fase SpeedIA — Pesado verificación `llama-bench` (19:50:34, 19:51:52, 19:55:26, 19:58:46):**
   ```powershell
   & "$LLAMA\llama-bench.exe" -m $PESADO -p 512 -n 128 -r 3 -t 6 -ngl 0 -b 2048 -ub 512 -fa on -o md | Tee-Object C:\Modelos\resultados\speedia_pesado_1.md
   ```
   La corrida 3 (`19:55:26`) se contaminó porque el usuario abrió y usó una página web; se añadió una 4.ª corrida limpia (`19:58:46`) para completar 3 repeticiones válidas (`capturas/02_llama_bench_speedia_pesado_1a3.png`, `capturas/03_llama_bench_speedia_pesado_4.png`, `datos/salidas/speedia_pesado_1.md` a `4.md`).
9. **Fase SpeedIA — Pesado servidor PRE-FIX (20:02:57 a 20:03:32):**
   ```powershell
   cargo run -p speedia-cli -- run $PESADO --profile builtin:fast --port 8080 --dry-run
   cargo run -p speedia-cli -- run $PESADO --profile builtin:fast --port 8080
   ```
   Se detectó que `speedia-cli` omitió `-ngl 0` (`capturas/04_server_prefix_pesado_en_ejecucion.jpg`, `capturas/05_server_prefix_pesado_resultados.jpg`, `capturas/06_cli_prefix_dryrun_y_run_sin_ngl0.png`).
10. **Diagnóstico y corrección del bug P-01 (20:05 a 20:40:16):** inspección de `profile list --model $PESADO`, `AppData\Local\SpeedIA`, `bench_cache.json`, `profiles.json` y código fuente Rust (`capturas/07_cli_prefix_profile_list_ngl_auto.png` a `capturas/10_busqueda_resolve_builtin_profiles.png`); corrección aplicada en commit `a0242ca1f9c7afcb311ec96c61ce55c91f60e62f` (`20:40:16 -0600`) con verificación de 215 tests del workspace.
11. **Reinicio del equipo y prueba POST-FIX — Pesado servidor (21:10:03 a 21:10:22):** arranque limpio tras reiniciar Windows, ejecución de `cargo run -p speedia-cli -- run $PESADO --profile builtin:fast --port 8080` y script de 3 pasadas (`capturas/11_server_postfix_pesado_en_ejecucion.jpg`, `capturas/12_server_postfix_pesado_resultados.jpg`, `datos/salidas/postfix_server_pesado.txt`).
12. **Recolección de evidencias POST-FIX (21:16:42 a 21:17:06):** obtención de metadatos Git/hardware/versión/SHA-256 y capturas literales POST-FIX de `profile list` y `run --dry-run` para ambos modelos (`capturas/13_recoleccion_evidencia_sha256.png`, `capturas/14_recoleccion_evidencia_zip_completado.png`, `datos/salidas/entorno_y_git.txt`, `datos/salidas/llama_version.txt`, `datos/salidas/modelos_sha256.txt`, `datos/salidas/postfix_profile_list_Llama-3.2-3B-Instruct-Q4_K_M.txt`, `datos/salidas/postfix_profile_list_gpt-oss-20b-MXFP4.txt`, `datos/salidas/postfix_dryrun_Llama-3.2-3B-Instruct-Q4_K_M.txt`, `datos/salidas/postfix_dryrun_gpt-oss-20b-MXFP4.txt`).

### Desviaciones respecto al manual

- **No se alternó el orden vainilla / SpeedIA / vainilla / SpeedIA** (§4 del manual y §3.7.4 de las instrucciones): se ejecutaron primero las pruebas vainilla y después las de SpeedIA, separadas por bloques y un reinicio previo al POST-FIX.
- **No se ejecutó la prueba opcional de chat web** (§5.3 del manual).
- **Redirección en PowerShell 5.1:** `Tee-Object` guardó los `.md` en UTF-16LE y corrompió el símbolo `±` de `llama-bench` a `┬▒` por la página de códigos de la consola. En `datos/salidas/*.md` se conservó el texto literal recodificado a UTF-8 para legibilidad.
- **No se guardaron en disco las salidas crudas de `llama-server` vainilla (3B y 20B) ni el log de `speedia-cli bench` del modelo ligero.**
- **Corrida extra `speedia_pesado_4.md`:** añadida para reemplazar la corrida 3 contaminada por uso del navegador (sin borrar ni ocultar la corrida 3).
- **Plan de energía:** Windows solo dispone del plan `Equilibrado` (Modern Standby), como ya anticipaba el manual §4; SpeedIA emitió `Safety note (PowerPlanMissing)` y mantuvo el plan vigente.

---

## 3.5 Resultados de la prueba vainilla

### 3.5.1 Versión de `llama.cpp` verificada

Fuente: `datos/salidas/llama_version.txt`.

```text
=== llama-bench --version ===
load_backend: loaded RPC backend from C:\Users\<USER>\AppData\Local\SpeedIA\SpeedIA\data\engines\llama.cpp\b13091-vulkan\ggml-rpc.dll
ggml_vulkan: Found 1 Vulkan devices:
ggml_vulkan: 0 = AMD Radeon (TM) Graphics (AMD proprietary driver) | uma: 1 | rebar: 0 | fp16: 1 | bf16: 0 | fp4: 0 | warp size: 64 | shared memory: 32768 | int dot: 0 | matrix cores: none
load_backend: loaded Vulkan backend from C:\Users\<USER>\AppData\Local\SpeedIA\SpeedIA\data\engines\llama.cpp\b13091-vulkan\ggml-vulkan.dll
load_backend: loaded CPU backend from C:\Users\<USER>\AppData\Local\SpeedIA\SpeedIA\data\engines\llama.cpp\b13091-vulkan\ggml-cpu-haswell.dll
version: 1.1.1-dev (build 13091, commit 7c02357ab)
built with Clang 22.1.8 for Windows x86_64
=== llama-server --version ===
version: 1.1.1-dev (build 13091, commit 7c02357ab)
built with Clang 22.1.8 for Windows x86_64
```

### 3.5.2 Modelo ligero (`Llama-3.2-3B-Instruct-Q4_K_M.gguf`)

**Comandos ejecutados (`llama-bench`):**

```powershell
& "$LLAMA\llama-bench.exe" -m $LIGERO -p 512 -n 128 -r 3 -o md | Tee-Object C:\Modelos\resultados\vainilla_ligero_1.md
& "$LLAMA\llama-bench.exe" -m $LIGERO -p 512 -n 128 -r 3 -o md | Tee-Object C:\Modelos\resultados\vainilla_ligero_2.md
& "$LLAMA\llama-bench.exe" -m $LIGERO -p 512 -n 128 -r 3 -o md | Tee-Object C:\Modelos\resultados\vainilla_ligero_3.md
```

**Tablas literales de `llama-bench`:**

*Repetición 1 (`datos/salidas/vainilla_ligero_1.md`, `2026-12-11 13:17:18`):*
```markdown
| model                          |       size |     params | backend    | ngl |            test |                  t/s |
| ------------------------------ | ---------: | ---------: | ---------- | --: | --------------: | -------------------: |
| llama 3B Q4_K - Medium         |   1.87 GiB |     3.21 B | Vulkan     |  -1 |           pp512 |        125.70 ┬▒ 0.35 |
| llama 3B Q4_K - Medium         |   1.87 GiB |     3.21 B | Vulkan     |  -1 |           tg128 |         19.47 ┬▒ 0.05 |

build: 7c02357ab (13091)
```

*Repetición 2 (`datos/salidas/vainilla_ligero_2.md`, `2026-12-11 13:20:08`):*
```markdown
| model                          |       size |     params | backend    | ngl |            test |                  t/s |
| ------------------------------ | ---------: | ---------: | ---------- | --: | --------------: | -------------------: |
| llama 3B Q4_K - Medium         |   1.87 GiB |     3.21 B | Vulkan     |  -1 |           pp512 |        126.19 ┬▒ 0.21 |
| llama 3B Q4_K - Medium         |   1.87 GiB |     3.21 B | Vulkan     |  -1 |           tg128 |         19.75 ┬▒ 0.46 |

build: 7c02357ab (13091)
```

*Repetición 3 (`datos/salidas/vainilla_ligero_3.md`, `2026-12-11 13:22:56`):*
```markdown
| model                          |       size |     params | backend    | ngl |            test |                  t/s |
| ------------------------------ | ---------: | ---------: | ---------- | --: | --------------: | -------------------: |
| llama 3B Q4_K - Medium         |   1.87 GiB |     3.21 B | Vulkan     |  -1 |           pp512 |        126.42 ┬▒ 0.04 |
| llama 3B Q4_K - Medium         |   1.87 GiB |     3.21 B | Vulkan     |  -1 |           tg128 |         20.37 ┬▒ 0.02 |

build: 7c02357ab (13091)
```

**Configuración por defecto observada (`datos/salidas/vainilla_ligero_1.md` a `3.md`):**
- `backend`: `Vulkan` (impreso explícitamente).
- `ngl`: `-1` (todas las capas descargadas a la GPU integrada por defecto).
- `threads`, `n_batch`, `n_ubatch`, `fa`, `mmap`: valores por defecto compilados de `llama-bench` b13091 (no impresos como columna al no modificarse por línea de comandos; nótese que `fa` solo apareció cuando se forzó `-fa on`). Contexto en `llama-bench`: no aplica (prueba fija `pp512`/`tg128`).

**Estadísticos `llama-bench` — Ligero vainilla:**
- **Con las 3 repeticiones:**
  - `pp512`: mediana **126.19 t/s**, desviación estándar entre corridas `0.37 t/s`, mín `125.70`, máx `126.42` (amplitud `0.57 %`).
  - `tg128`: mediana **19.75 t/s**, desviación estándar entre corridas `0.46 t/s`, mín `19.47`, máx `20.37` (amplitud `4.56 %`).
- **Descartando la rep. 1 (`125.70` / `19.47 t/s`) por lectura en frío desde disco (reps. 2–3):**
  - `pp512`: mediana/media **126.31 t/s** (`126.19` y `126.42`).
  - `tg128`: mediana/media **20.06 t/s** (`19.75` y `20.37`).

**Prueba de servidor vainilla (ligero):**
- Comando del manual ejecutado: `& "$LLAMA\llama-server.exe" -m $LIGERO --port 8080` seguido del script de 3 peticiones.
- **Archivo literal de salida:** no guardado en `datos/salidas/` (no medido con respaldo en archivo individual por repetición).
- **Referencia consolidada registrada en la primera parte de la sesión (sin archivo crudo adjunto):** `pp` ~`109.8 t/s`, `tg` ~`18.0 t/s`, memoria de proceso/sistema `14.2 GB` (`71 %` de RAM global), tiempo de carga `7.4 s`.
- **Impresión cualitativa (chat web §5.3):** no medido.

---

### 3.5.3 Modelo pesado (`gpt-oss-20b-MXFP4.gguf`)

**Comandos ejecutados (`llama-bench`):**

```powershell
& "$LLAMA\llama-bench.exe" -m $PESADO -p 512 -n 128 -r 3 -o md | Tee-Object C:\Modelos\resultados\vainilla_pesado_1.md
& "$LLAMA\llama-bench.exe" -m $PESADO -p 512 -n 128 -r 3 -o md | Tee-Object C:\Modelos\resultados\vainilla_pesado_2.md
& "$LLAMA\llama-bench.exe" -m $PESADO -p 512 -n 128 -r 3 -o md | Tee-Object C:\Modelos\resultados\vainilla_pesado_3.md
```

**Tablas literales de `llama-bench`:**

*Repetición 1 (`datos/salidas/vainilla_pesado_1.md`, `2026-12-11 13:36:14`):*
```markdown
| model                          |       size |     params | backend    | ngl |            test |                  t/s |
| ------------------------------ | ---------: | ---------: | ---------- | --: | --------------: | -------------------: |
| gpt-oss 20B MXFP4 MoE          |  11.27 GiB |    20.91 B | Vulkan     |  -1 |           pp512 |         85.61 ┬▒ 0.74 |
| gpt-oss 20B MXFP4 MoE          |  11.27 GiB |    20.91 B | Vulkan     |  -1 |           tg128 |         12.40 ┬▒ 0.01 |

build: 7c02357ab (13091)
```

*Repetición 2 (`datos/salidas/vainilla_pesado_2.md`, `2026-12-11 13:38:16`):*
```markdown
| model                          |       size |     params | backend    | ngl |            test |                  t/s |
| ------------------------------ | ---------: | ---------: | ---------- | --: | --------------: | -------------------: |
| gpt-oss 20B MXFP4 MoE          |  11.27 GiB |    20.91 B | Vulkan     |  -1 |           pp512 |         86.69 ┬▒ 1.00 |
| gpt-oss 20B MXFP4 MoE          |  11.27 GiB |    20.91 B | Vulkan     |  -1 |           tg128 |         12.40 ┬▒ 0.02 |

build: 7c02357ab (13091)
```

*Repetición 3 (`datos/salidas/vainilla_pesado_3.md`, `2026-12-11 13:39:42`):*
```markdown
| model                          |       size |     params | backend    | ngl |            test |                  t/s |
| ------------------------------ | ---------: | ---------: | ---------- | --: | --------------: | -------------------: |
| gpt-oss 20B MXFP4 MoE          |  11.27 GiB |    20.91 B | Vulkan     |  -1 |           pp512 |         86.67 ┬▒ 0.94 |
| gpt-oss 20B MXFP4 MoE          |  11.27 GiB |    20.91 B | Vulkan     |  -1 |           tg128 |         12.43 ┬▒ 0.00 |

build: 7c02357ab (13091)
```

**Configuración por defecto observada (`datos/salidas/vainilla_pesado_1.md` a `3.md`):**
- `backend`: `Vulkan`.
- `ngl`: `-1` (todas las capas en GPU integrada por defecto).
- `threads`, `n_batch`, `n_ubatch`, `fa`, `mmap`: valores por defecto de `llama-bench` b13091 (no impresos como columnas adicionales).

**Estadísticos `llama-bench` — Pesado vainilla:**
- **Con las 3 repeticiones:**
  - `pp512`: mediana **86.67 t/s**, desviación estándar `0.62 t/s`, mín `85.61`, máx `86.69` (amplitud `1.25 %`).
  - `tg128`: mediana **12.40 t/s**, desviación estándar `0.02 t/s`, mín `12.40`, máx `12.43` (amplitud `0.24 %`).
- **Descartando la rep. 1 (`85.61` / `12.40 t/s`) por lectura en frío desde disco (reps. 2–3):**
  - `pp512`: mediana/media **86.68 t/s** (`86.69` y `86.67`).
  - `tg128`: mediana/media **12.42 t/s** (`12.40` y `12.43`).

**Prueba de servidor vainilla (pesado):**
- Comando del manual ejecutado: `& "$LLAMA\llama-server.exe" -m $PESADO --port 8080` seguido del script de 3 peticiones.
- **Archivo literal de salida:** no guardado en `datos/salidas/` (no medido con respaldo en archivo individual por repetición).
- **Referencia consolidada registrada en la primera parte de la sesión (sin archivo crudo adjunto):** `pp` ~`68.8 t/s`, `tg` ~`12.0 t/s`, RAM `13.9 GB` (`69 %` de RAM global).
- **Impresión cualitativa (chat web §5.3):** no medido.

---

## 3.6 Resultados con SpeedIA

### 3.6.1 Modelo ligero (`Llama-3.2-3B-Instruct-Q4_K_M.gguf`)

**Autoajuste (`speedia-cli bench`):**
- Comando ejecutado según manual:
  ```powershell
  cargo run -p speedia-cli -- bench $LIGERO --goal fast --n-prompt 512 --n-gen 128 --repetitions 3 --no-cache
  ```
- **Informe literal de consola y entrada en caché:** no guardado en archivo; `datos/bench_cache.json` solo contiene la entrada de `gpt-oss-20b` (ver hallazgo P-03).
- **Configuración aplicada en verificación y perfil `builtin:fast`** (confirmada en `datos/salidas/postfix_dryrun_Llama-3.2-3B-Instruct-Q4_K_M.txt` y `datos/salidas/speedia_ligero_1.md` a `3.md`):
  - `threads = 6`, `ngl = auto` (en `llama-bench` equivale a `-1` en Vulkan), `ctx_size = 8192`, `batch_size = 2048`, `ubatch_size = 512`, `flash_attn = on` (`fa = 1`), `mlock = true` (`-lm mlock`).
  - Resultado de partida de la heurística de SpeedIA para el ligero: no medido en archivo literal.

**Verificación independiente con `llama-bench` (`datos/salidas/speedia_ligero_1.md` a `3.md`):**

*Repetición 1 (`datos/salidas/speedia_ligero_1.md`, `2026-12-11 14:07:42`):*
```markdown
| model                          |       size |     params | backend    | ngl |  fa |            test |                  t/s |
| ------------------------------ | ---------: | ---------: | ---------- | --: | --: | --------------: | -------------------: |
| llama 3B Q4_K - Medium         |   1.87 GiB |     3.21 B | Vulkan     |  -1 |   1 |           pp512 |        126.48 ┬▒ 0.06 |
| llama 3B Q4_K - Medium         |   1.87 GiB |     3.21 B | Vulkan     |  -1 |   1 |           tg128 |         19.85 ┬▒ 0.13 |

build: 7c02357ab (13091)
```

*Repetición 2 (`datos/salidas/speedia_ligero_2.md`, `2026-12-11 14:10:28`):*
```markdown
| model                          |       size |     params | backend    | ngl |  fa |            test |                  t/s |
| ------------------------------ | ---------: | ---------: | ---------- | --: | --: | --------------: | -------------------: |
| llama 3B Q4_K - Medium         |   1.87 GiB |     3.21 B | Vulkan     |  -1 |   1 |           pp512 |        126.46 ┬▒ 0.04 |
| llama 3B Q4_K - Medium         |   1.87 GiB |     3.21 B | Vulkan     |  -1 |   1 |           tg128 |         20.39 ┬▒ 0.02 |

build: 7c02357ab (13091)
```

*Repetición 3 (`datos/salidas/speedia_ligero_3.md`, `2026-12-11 14:12:04`):*
```markdown
| model                          |       size |     params | backend    | ngl |  fa |            test |                  t/s |
| ------------------------------ | ---------: | ---------: | ---------- | --: | --: | --------------: | -------------------: |
| llama 3B Q4_K - Medium         |   1.87 GiB |     3.21 B | Vulkan     |  -1 |   1 |           pp512 |        126.53 ┬▒ 0.07 |
| llama 3B Q4_K - Medium         |   1.87 GiB |     3.21 B | Vulkan     |  -1 |   1 |           tg128 |         20.39 ┬▒ 0.02 |

build: 7c02357ab (13091)
```

- **Estadísticos `llama-bench` — Ligero SpeedIA (3 repeticiones):**
  - `pp512`: mediana **126.48 t/s**, desviación estándar `0.04 t/s`, mín `126.46`, máx `126.53` (amplitud `0.06 %`).
  - `tg128`: mediana **20.39 t/s**, desviación estándar `0.31 t/s`, mín `19.85`, máx `20.39` (amplitud `2.65 %`).
  - *(Solo reps. 2–3: `pp512 = 126.50 t/s`, `tg128 = 20.39 t/s`.)*

**Prueba de servidor con perfil — PRE-FIX (con bug):**
- Perfil lanzado: `builtin:fast` (`-t 6 -c 8192 -b 2048 -ub 512 -fa on -lm mlock`, `ngl=auto` por heurística). Aunque se ejecutó antes del parche, en este modelo la heurística ya coincidía con `ngl=auto`.
- Resultados literales de las 3 pasadas visibles en la consola derecha de `capturas/04_server_prefix_pesado_en_ejecucion.jpg` y `capturas/05_server_prefix_pesado_resultados.jpg` (transcritos en `datos/salidas/prefix_server_ligero_y_pesado.txt`):
  ```text
  1 | pp 110.8 t/s (562 tok) | tg 18.2 t/s (128 tok)
  2 | pp 112.0 t/s (562 tok) | tg 18.3 t/s (128 tok)
  3 | pp 112.1 t/s (562 tok) | tg 17.9 t/s (128 tok)
  ```
  - Medianas PRE-FIX (ligero servidor): **`pp = 112.0 t/s`**, **`tg = 18.2 t/s`**.
  - Memoria y carga: sin captura de Administrador de tareas adjunta para el 3B (en la primera mitad de la sesión se registró ~`1.17 GB` de proceso / `30 %` de RAM global y `1.5 s` de carga).
- **POST-FIX (ligero servidor):** ver sección 3.7 (se verificaron `profile list` y `--dry-run`, pero no se repitió la ejecución del servidor POST-FIX para el modelo ligero: **no medido**).

---

### 3.6.2 Modelo pesado (`gpt-oss-20b-MXFP4.gguf`)

**Comando de `speedia-cli bench`:**

```powershell
cargo run -p speedia-cli -- bench $PESADO --goal fast --n-prompt 512 --n-gen 128 --repetitions 3 --no-cache --budget-secs 1200
```

**Informe literal de consola** (transcrito desde `capturas/01_speedia_bench_pesado.png`, guardado en `datos/salidas/speedia_bench_pesado.txt` y respaldado por `datos/bench_cache.json`):

```text
Autotuning 'gpt-oss-20b' (MXFP4_MOE) | goal: Fast | budget: 1200s
Press Ctrl+C to cancel cleanly and save a resumable checkpoint.
  [0/19   0%] Baseline (t=6, ngl=auto, b=2048, ub=512, fa=on, kv=f16)
  [1/19   5%] Baseline (t=6, ngl=auto, b=2048, ub=512, fa=on, kv=f16) | best=11.2 tok/s
  [1/19   5%] Threads: -t 3 | best=11.2 tok/s
  [2/19  11%] Threads: -t 3 | best=11.2 tok/s
  [2/19  11%] Threads: -t 5 | best=11.2 tok/s
  [3/19  16%] Threads: -t 5 | best=11.2 tok/s
  [3/19  16%] Threads: -t 7 | best=11.2 tok/s
  [4/19  21%] Threads: -t 7 | best=11.2 tok/s
  [4/19  21%] Threads: -t 9 | best=11.2 tok/s
  [5/19  26%] Threads: -t 9 | best=11.2 tok/s
  [5/19  26%] Threads: -t 12 | best=11.2 tok/s
  [6/19  32%] Threads: -t 12 | best=11.2 tok/s
  [6/19  32%] GPU layers: -ngl 0 | best=11.2 tok/s
  [7/19  37%] GPU layers: -ngl 0 | best=11.2 tok/s
  [7/19  37%] GPU layers: -ngl 12 | best=11.2 tok/s
  [8/19  42%] GPU layers: -ngl 12 | best=11.2 tok/s
  [8/19  42%] GPU layers: -ngl 24 | best=11.2 tok/s
  [9/19  47%] GPU layers: -ngl 24 | best=11.2 tok/s
  [9/19  47%] Batch size: -b 128 | best=13.7 tok/s
  [10/19  53%] Batch size: -b 128 | best=13.7 tok/s
  [10/19  53%] Batch size: -b 256 | best=13.7 tok/s
  [11/19  58%] Batch size: -b 256 | best=13.7 tok/s
  [11/19  58%] Batch size: -b 512 | best=13.7 tok/s
  [12/19  63%] Batch size: -b 512 | best=13.7 tok/s
  [12/19  63%] Batch size: -b 1024 | best=13.7 tok/s
  [13/19  68%] Batch size: -b 1024 | best=13.7 tok/s
  [13/19  68%] Micro-batch size: -ub 128 | best=13.7 tok/s
  [14/19  74%] Micro-batch size: -ub 128 | best=13.7 tok/s
  [14/19  74%] Micro-batch size: -ub 256 | best=13.7 tok/s
  [15/19  79%] Micro-batch size: -ub 256 | best=13.7 tok/s
  [15/19  79%] Micro-batch size: -ub 1024 | best=13.7 tok/s
  [16/19  84%] Micro-batch size: -ub 1024 | best=13.7 tok/s
  [16/19  84%] Flash Attention: -fa off | best=13.7 tok/s
  [17/19  89%] Flash Attention: -fa off | best=13.7 tok/s
  [17/19  89%] Generating Fast, Long Context, and Lightweight profiles | best=13.7 tok/s

Result: ~13.7 tok/s gen | 81.2 tok/s prompt (freshly benchmarked)
Baseline (6.6 heuristic): 11.2 tok/s gen | 81.8 tok/s prompt | Delta: +22.8% gen (tuned improvement)

Generated Profiles:
  - [builtin:fast] Fast | 13.7 tok/s gen | 81.2 tok/s pp | -t Some(6) -c Some(8192) -ngl Some(0) -b Some(2048) -ub Some(512) | priority=above_normal
  - [builtin:long_context] Long Context | 13.9 tok/s gen | 81.6 tok/s pp | -t Some(6) -c Some(32768) -ngl Some(0) -b Some(2048) -ub Some(1024) | priority=above_normal
  - [builtin:lightweight] Lightweight | 11.2 tok/s gen | 82.6 tok/s pp | -t Some(3) -c Some(2048) -ngl None -b Some(512) -ub Some(256) | priority=normal

Alternatives:
  - With Q3_K_M quantization: ~15.2 tok/s gen (~86 tok/s prompt) [estimated | fits=true]
  - With Q2_K quantization: ~17.5 tok/s gen (~94 tok/s prompt) [estimated | fits=true]
  - Long Context (q8_0 KV, max 131072 ctx): 13.9 tok/s gen [estimated | fits=true]
  - Lightweight (3 threads, 2K ctx): 11.2 tok/s gen [estimated | fits=true]
  - With GPU offload (-ngl 12): 12.5 tok/s gen [measured | fits=true]
```

**Configuración elegida (`chosen_config` en `datos/bench_cache.json`) frente a la partida heurística:**
- **Heurística de partida (`baseline_config`):** `threads = 6`, `gpu_layers = null` (`auto`), `ctx_size = 8192`, `batch_size = 2048`, `ubatch_size = 512`, `flash_attn = "on"`, `cache_type_k/v = null` (`f16`), `no_mmap = true`, `mlock = true`, `cpu_moe = false`, `n_cpu_moe = null`. Rendimiento medido: **`81.8398 t/s` pp / `11.1892 t/s` tg** (nótese que fue más lento que `llama-bench` vainilla `86.67 / 12.40 t/s`).
- **Configuración elegida (`chosen_config` / `builtin:fast`):** único parámetro modificado respecto a la heurística: **`gpu_layers = 0`** (`-ngl 0`). Resto idéntico (`threads = 6`, `ctx_size = 8192`, `batch_size = 2048`, `ubatch_size = 512`, `flash_attn = "on"`, `cache_type_k/v = null`, `no_mmap = true`, `mlock = true`, `cpu_moe = false`, `n_cpu_moe = null`). Rendimiento medido por el autotuner: **`81.2049 t/s` pp / `13.7374 t/s` tg** (`elapsed_ms = 1197856`, `throttling_detected = false`).
- **Detalle notable en los 17 ensayos de `datos/bench_cache.json`:** `-fa off` desplomó la generación a `8.59867 t/s` (`-37.41 %`); `-ngl 12` obtuvo `12.4563 t/s` y `-ngl 24` obtuvo `11.225 t/s`; `-b 512` (`13.8792 t/s`) y `-ub 1024` (`13.8556 t/s`) fueron rechazados como ruido (`+1.03 %` y `+0.86 %`).

**Verificación independiente con `llama-bench` (`datos/salidas/speedia_pesado_1.md` a `4.md`):**

```powershell
& "$LLAMA\llama-bench.exe" -m $PESADO -p 512 -n 128 -r 3 -t 6 -ngl 0 -b 2048 -ub 512 -fa on -o md | Tee-Object C:\Modelos\resultados\speedia_pesado_1.md
& "$LLAMA\llama-bench.exe" -m $PESADO -p 512 -n 128 -r 3 -t 6 -ngl 0 -b 2048 -ub 512 -fa on -o md | Tee-Object C:\Modelos\resultados\speedia_pesado_2.md
& "$LLAMA\llama-bench.exe" -m $PESADO -p 512 -n 128 -r 3 -t 6 -ngl 0 -b 2048 -ub 512 -fa on -o md | Tee-Object C:\Modelos\resultados\speedia_pesado_3.md
& "$LLAMA\llama-bench.exe" -m $PESADO -p 512 -n 128 -r 3 -t 6 -ngl 0 -b 2048 -ub 512 -fa on -o md | Tee-Object C:\Modelos\resultados\speedia_pesado_4.md
```

*Repetición 1 (`datos/salidas/speedia_pesado_1.md`, `2026-12-11 19:50:34`):*
```markdown
| model                          |       size |     params | backend    | ngl |  fa |            test |                  t/s |
| ------------------------------ | ---------: | ---------: | ---------- | --: | --: | --------------: | -------------------: |
| gpt-oss 20B MXFP4 MoE          |  11.27 GiB |    20.91 B | Vulkan     |   0 |   1 |           pp512 |         80.58 ┬▒ 1.65 |
| gpt-oss 20B MXFP4 MoE          |  11.27 GiB |    20.91 B | Vulkan     |   0 |   1 |           tg128 |         13.45 ┬▒ 0.39 |

build: 7c02357ab (13091)
```

*Repetición 2 (`datos/salidas/speedia_pesado_2.md`, `2026-12-11 19:51:52`):*
```markdown
| model                          |       size |     params | backend    | ngl |  fa |            test |                  t/s |
| ------------------------------ | ---------: | ---------: | ---------- | --: | --: | --------------: | -------------------: |
| gpt-oss 20B MXFP4 MoE          |  11.27 GiB |    20.91 B | Vulkan     |   0 |   1 |           pp512 |         81.28 ┬▒ 0.91 |
| gpt-oss 20B MXFP4 MoE          |  11.27 GiB |    20.91 B | Vulkan     |   0 |   1 |           tg128 |         13.69 ┬▒ 0.15 |

build: 7c02357ab (13091)
```

*Repetición 3 — **CONTAMINADA** (usuario abrió y usó una página web durante la ejecución; `datos/salidas/speedia_pesado_3.md`, `2026-12-11 19:55:26`):*
```markdown
| model                          |       size |     params | backend    | ngl |  fa |            test |                  t/s |
| ------------------------------ | ---------: | ---------: | ---------- | --: | --: | --------------: | -------------------: |
| gpt-oss 20B MXFP4 MoE          |  11.27 GiB |    20.91 B | Vulkan     |   0 |   1 |           pp512 |         78.33 ┬▒ 1.96 |
| gpt-oss 20B MXFP4 MoE          |  11.27 GiB |    20.91 B | Vulkan     |   0 |   1 |           tg128 |         10.96 ┬▒ 1.97 |

build: 7c02357ab (13091)
```

*Repetición 4 — reemplazo limpio (`datos/salidas/speedia_pesado_4.md`, `2026-12-11 19:58:46`):*
```markdown
| model                          |       size |     params | backend    | ngl |  fa |            test |                  t/s |
| ------------------------------ | ---------: | ---------: | ---------- | --: | --: | --------------: | -------------------: |
| gpt-oss 20B MXFP4 MoE          |  11.27 GiB |    20.91 B | Vulkan     |   0 |   1 |           pp512 |         80.73 ┬▒ 1.49 |
| gpt-oss 20B MXFP4 MoE          |  11.27 GiB |    20.91 B | Vulkan     |   0 |   1 |           tg128 |         13.51 ┬▒ 0.06 |

build: 7c02357ab (13091)
```

- **Estadísticos `llama-bench` — Pesado SpeedIA:**
  - **3 repeticiones limpias (1, 2 y 4; excluyendo la 3 por contaminación confirmada de navegador):**
    - `pp512`: mediana **80.73 t/s**, desviación estándar `0.37 t/s`, mín `80.58`, máx `81.28` (amplitud `0.87 %`).
    - `tg128`: mediana **13.51 t/s**, desviación estándar `0.12 t/s`, mín `13.45`, máx `13.69` (amplitud `1.78 %`).
  - **Incluyendo las 4 repeticiones (con la 3 contaminada = `78.33` / `10.96 t/s`):**
    - `pp512`: mediana **80.66 t/s**, desviación estándar `1.30 t/s`, mín `78.33`, máx `81.28`.
    - `tg128`: mediana **13.48 t/s**, desviación estándar `1.30 t/s`, mín `10.96`, máx `13.69`.

**Prueba de servidor con perfil — PRE-FIX (con bug):**
- **Advertencia:** esta corrida se realizó **antes de corregir el bug P-01**. `speedia-cli run` ignoró `bench_cache.json` y lanzó el servidor **sin `-ngl 0`**, por lo que la configuración ejecutada **NO era la afinada** sino la heurística con descarga automática a Vulkan.
- Comando realmente lanzado (`datos/salidas/prefix_dryrun_y_run_pesado.txt`, `capturas/06_cli_prefix_dryrun_y_run_sin_ngl0.png`):
  ```powershell
  C:\Users\<USER>\AppData\Local\SpeedIA\SpeedIA\data\engines\llama.cpp\b13091-vulkan\llama-server.exe -m C:\Modelos\gpt-oss-20b-MXFP4.gguf --host 127.0.0.1 --port 8080 -t 6 -c 8192 -b 2048 -ub 512 -fa on -lm mlock
  ```
- Resultados de las 3 pasadas (`capturas/04_server_prefix_pesado_en_ejecucion.jpg`, `capturas/05_server_prefix_pesado_resultados.jpg`, `datos/salidas/prefix_server_ligero_y_pesado.txt`):
  ```text
  1 | pp 48.0 t/s (561 tok) | tg 11.1 t/s (128 tok)
  2 | pp 68.4 t/s (561 tok) | tg 11.3 t/s (128 tok)
  3 | pp 68.2 t/s (561 tok) | tg 11.3 t/s (128 tok)
  ```
  - Medianas PRE-FIX (pesado servidor): **`pp = 68.2 t/s`**, **`tg = 11.3 t/s`** (mín `11.1`, máx `11.3`).
  - Memoria y recursos: proceso `llama-server` mostró `873.5 MB` en ejecución y `851.8 MB` al finalizar, pero la RAM total del sistema estuvo en **`58 %`** (pesos en memoria compartida de GPU integrada) y la GPU alcanzó **`96.1 %`** (`98 %` global). Tiempo de carga: `5.76 s` (`0.05.758.229`).
- **POST-FIX (pesado servidor):** ver sección 3.7.

---

## 3.7 Pruebas posteriores a la corrección (POST-FIX)

Commit aplicado: `a0242ca1f9c7afcb311ec96c61ce55c91f60e62f` (`fix(cli): hydrate built-in profiles from bench_cache via shared engine helpers`). Batería del workspace ejecutada tras el parche: `cargo fmt`, `cargo clippy` (0 warnings), `cargo test --workspace` (215 passed, 0 failed) y tests UI (`npm run typecheck`, `test`, `build`).

### 3.7.1 `speedia-cli profile list --model <modelo>` (ambos modelos)

**Modelo ligero (`datos/salidas/postfix_profile_list_Llama-3.2-3B-Instruct-Q4_K_M.txt`):**
```text
Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.37s
     Running `target\debug\speedia-cli.exe profile list --model C:\Modelos\Llama-3.2-3B-Instruct-Q4_K_M.gguf`
Active profile: builtin:long_context
  [builtin:fast] Fast (builtin, heuristic) - ctx=8192 threads=6 ngl=auto
* [builtin:long_context] Long Context (builtin, heuristic) - ctx=32768 threads=6 ngl=auto
  [builtin:lightweight] Lightweight (builtin, heuristic) - ctx=2048 threads=3 ngl=auto
```
- **Observación:** los tres perfiles indican `(builtin, heuristic)` y `ngl=auto` porque `datos/bench_cache.json` solo contiene la entrada de `gpt-oss-20b` (hallazgo P-03).

**Modelo pesado (`datos/salidas/postfix_profile_list_gpt-oss-20b-MXFP4.txt`):**
```text
Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.65s
     Running `target\debug\speedia-cli.exe profile list --model C:\Modelos\gpt-oss-20b-MXFP4.gguf`
Active profile: builtin:long_context
  [builtin:fast] Fast (builtin, cache) - ctx=8192 threads=6 ngl=0
* [builtin:long_context] Long Context (builtin, cache) - ctx=32768 threads=6 ngl=0
  [builtin:lightweight] Lightweight (builtin, cache) - ctx=2048 threads=3 ngl=auto
```
- **Observación:** los tres perfiles indican `(builtin, cache)`. `[builtin:fast]` (`ctx=8192 threads=6 ngl=0`) y `[builtin:long_context]` (`ctx=32768 threads=6 ngl=0`) hidratan correctamente `ngl=0` coincidiendo con el informe del autoajuste (`datos/salidas/speedia_bench_pesado.txt` y `datos/bench_cache.json`); `[builtin:lightweight]` conserva `ngl=auto` tal como generó el autotuner (`-ngl None`).

### 3.7.2 `speedia-cli run <modelo> --profile builtin:fast --port 8080 --dry-run` (ambos modelos)

**Modelo ligero (`datos/salidas/postfix_dryrun_Llama-3.2-3B-Instruct-Q4_K_M.txt`):**
```text
Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.38s
     Running `target\debug\speedia-cli.exe run C:\Modelos\Llama-3.2-3B-Instruct-Q4_K_M.gguf --profile builtin:fast --port 8080 --dry-run`
Notice: detected pending restore journal entries from a previous unexpected shutdown.
Startup recovery (dry_run=true, recovered=false, remaining_entries=1):
  Warning (DryRunSimulated): Dry-run mode active: simulated startup recovery without modifying Windows or restore.json.
  [dry-run] Would remove stale process priority entry for dead PID 17048.
Profile: builtin:fast (source: heuristic)
Command: C:\Users\<USER>\AppData\Local\SpeedIA\SpeedIA\data\engines\llama.cpp\b13091-vulkan\llama-server.exe -m C:\Modelos\Llama-3.2-3B-Instruct-Q4_K_M.gguf --host 127.0.0.1 --port 8080 -t 6 -c 8192 -b 2048 -ub 512 -fa on -lm mlock
[dry-run] High Performance power plan absent; would keep 'Equilibrado' (381b4222-f694-41f0-9685-ff5bb260df2e).
[dry-run] Would journal and set process priority of PID 0 to 'above_normal'.
Safety note (PowerPlanMissing): No High Performance power plan exists on this system (Modern Standby); keeping current power plan.
Safety note (DryRunSimulated): Dry-run mode active: simulated system changes without modifying Windows or writing restore.json.
[dry-run] Would clear process priority entry for PID 0
```

**Modelo pesado (`datos/salidas/postfix_dryrun_gpt-oss-20b-MXFP4.txt`):**
```text
Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.37s
     Running `target\debug\speedia-cli.exe run C:\Modelos\gpt-oss-20b-MXFP4.gguf --profile builtin:fast --port 8080 --dry-run`
Notice: detected pending restore journal entries from a previous unexpected shutdown.
  Warning (DryRunSimulated): Dry-run mode active: simulated startup recovery without modifying Windows or restore.json.
Startup recovery (dry_run=true, recovered=false, remaining_entries=1):
  [dry-run] Would remove stale process priority entry for dead PID 17048.
Profile: builtin:fast (source: cache)
Command: C:\Users\<USER>\AppData\Local\SpeedIA\SpeedIA\data\engines\llama.cpp\b13091-vulkan\llama-server.exe -m C:\Modelos\gpt-oss-20b-MXFP4.gguf --host 127.0.0.1 --port 8080 -t 6 -ngl 0 -c 8192 -b 2048 -ub 512 -fa on -lm mlock
[dry-run] High Performance power plan absent; would keep 'Equilibrado' (381b4222-f694-41f0-9685-ff5bb260df2e).
[dry-run] Would journal and set process priority of PID 0 to 'above_normal'.
Safety note (PowerPlanMissing): No High Performance power plan exists on this system (Modern Standby); keeping current power plan.
Safety note (DryRunSimulated): Dry-run mode active: simulated system changes without modifying Windows or writing restore.json.
[dry-run] Would clear process priority entry for PID 0
```
- **Confirmación:** en el pesado imprime `Profile: builtin:fast (source: cache)` y el comando incluye explícitamente `-ngl 0`:
  `...llama-server.exe -m C:\Modelos\gpt-oss-20b-MXFP4.gguf --host 127.0.0.1 --port 8080 -t 6 -ngl 0 -c 8192 -b 2048 -ub 512 -fa on -lm mlock`.

### 3.7.3 Prueba de servidor POST-FIX (script §5.2)

- **Modelo ligero (POST-FIX):** **no medido** (no se volvió a lanzar el servidor del 3B tras el parche; `--dry-run` confirmó exactamente los mismos argumentos que PRE-FIX al mantenerse en `source: heuristic`).
- **Modelo pesado (POST-FIX — tras reinicio limpio de Windows):**
  - Comando ejecutado:
    ```powershell
    cargo run -p speedia-cli -- run $PESADO --profile builtin:fast --port 8080
    ```
  - Script de 3 pasadas (`capturas/11_server_postfix_pesado_en_ejecucion.jpg`, `capturas/12_server_postfix_pesado_resultados.jpg`, `datos/salidas/postfix_server_pesado.txt`):
    ```text
    1 | pp 62.1 t/s (561 tok) | tg 12.9 t/s (128 tok)
    2 | pp 63.7 t/s (561 tok) | tg 12.8 t/s (128 tok)
    3 | pp 64.1 t/s (561 tok) | tg 12.4 t/s (128 tok)
    ```
  - Tiempos exactos reportados en `stderr` de `llama-server`:
    - Task 0: `prompt eval = 62.06 t/s`, `eval = 12.86 t/s`, `total = 18994.41 ms`.
    - Task 131: `prompt eval = 63.67 t/s`, `eval = 12.82 t/s`, `total = 18793.23 ms`.
    - Task 262: `prompt eval = 64.14 t/s`, `eval = 12.43 t/s`, `total = 19043.52 ms`.
  - **Medianas POST-FIX (pesado servidor):** **`pp = 63.7 t/s`** (mín `62.1`, máx `64.1`), **`tg = 12.8 t/s`** (mín `12.4`, máx `12.9`).
  - **Memoria y recursos:** proceso `llama-server` marcó **`11,831.6 MB`** (~11.83 GB / 11.55 GiB) durante la carga/generación y **`11,823.3 MB`** al finalizar; RAM total del equipo **`61 %`**. Tiempo de carga del modelo hasta `listening`: **`27.80 s`** (`0.27.798.599`). En `capturas/11_server_postfix_pesado_en_ejecucion.jpg` (durante evaluación de prompt), `llama-server` marcó **`33.7 %` de CPU** (`43 %` global) y **`~91.1 %` de GPU** (`97 %` global).

### 3.7.4 Ronda alternada de servidor en igualdad de temperatura (vainilla / SpeedIA / vainilla / SpeedIA)

- **Estado:** **no medido.** No se ejecutó la repetición alternada de `llama-server` vainilla y SpeedIA después del parche.

### 3.7.5 Diferencias exactas entre el comando afinado y el comando vainilla (pesado 20B)

| Parámetro | Comando vainilla (`llama-server`) | Comando afinado SpeedIA POST-FIX (`builtin:fast`) |
| --- | --- | --- |
| `-m` | `C:\Modelos\gpt-oss-20b-MXFP4.gguf` | `C:\Modelos\gpt-oss-20b-MXFP4.gguf` |
| `--host` / `--port` | defecto / `8080` | `127.0.0.1` / `8080` |
| `-t` (hilos) | defecto de `llama-server` | `6` |
| `-ngl` (capas GPU) | defecto (`-1`, GPU Vulkan) | **`0`** (solo CPU para capas del modelo) |
| `-c` (contexto por slot) | defecto (máximo del modelo / auto) | **`8192`** (`n_slots = 4, n_ctx_slot = 8192, kv_unified = 'true'`) |
| `-b` / `-ub` | defecto | `2048` / `512` |
| `-fa` | defecto | `on` |
| `-lm` (carga/bloqueo) | defecto (`mmap`) | `mlock` (`no_mmap` / bloqueo en RAM física) |
| Prioridad del proceso | `normal` | `above_normal` (aplicada por `speedia-cli`) |

### 3.7.6 Coherencia entre perfiles hidratados e informe del autoajuste

- Para `gpt-oss-20b-MXFP4.gguf`, los tres perfiles mostrados por `profile list` POST-FIX coinciden parámetro a parámetro con el informe de `speedia-cli bench` (`datos/salidas/speedia_bench_pesado.txt` y `datos/bench_cache.json`).
- Para `Llama-3.2-3B-Instruct-Q4_K_M.gguf`, no existe entrada en `datos/bench_cache.json`, por lo que `profile list` recurre a `heuristic` (documentado como hallazgo **P-03**).

---

## 3.8 Comparación y análisis

> **Separación observación / interpretación:** las tablas y fórmulas siguientes reflejan estrictamente los datos medidos. Las explicaciones sobre causas subyacentes se marcan explícitamente como *hipótesis*.

### 3.8.1 Tabla comparativa completa

Fórmula aplicada sobre medianas:

`Cambio % = ((SpeedIA - Vainilla) / Vainilla) × 100`

| Modelo | Herramienta | Fase | Métrica | Vainilla (mediana) | SpeedIA (mediana) | Cálculo explícito | Cambio % | Clasificación (§7.2) |
| --- | --- | --- | --- | ---: | ---: | --- | ---: | --- |
| Ligero (3B) | `llama-bench` | `n/a` | `pp512` (t/s) | 126.19 | 126.48 | `(126.48 - 126.19) / 126.19 × 100` | **+0.23 %** | Ruido (< 5 %) |
| Ligero (3B) | `llama-bench` | `n/a` | `tg128` (t/s) | 19.75 | 20.39 | `(20.39 - 19.75) / 19.75 × 100` | **+3.24 %** | Ruido (< 5 %) |
| Ligero (3B) | `servidor` | `PRE-FIX` | `pp` (t/s) | 109.8* | 112.0 | `(112.0 - 109.8) / 109.8 × 100` | **+2.00 %** | Ruido (< 5 %) |
| Ligero (3B) | `servidor` | `PRE-FIX` | `tg` (t/s) | 18.0* | 18.2 | `(18.2 - 18.0) / 18.0 × 100` | **+1.11 %** | Ruido (< 5 %) |
| Ligero (3B) | `servidor` | `POST-FIX` | `pp` / `tg` | 109.8* / 18.0* | no medido | — | — | No medido |
| Pesado (20B) | `llama-bench` | `n/a` | `pp512` (t/s) | 86.67 | 80.73 | `(80.73 - 86.67) / 86.67 × 100` | **-6.85 %** | Marginal negativo (5–10 %) |
| Pesado (20B) | `llama-bench` | `n/a` | `tg128` (t/s) | 12.40 | 13.51 | `(13.51 - 12.40) / 12.40 × 100` | **+8.95 %** | Marginal positivo (5–10 %) |
| Pesado (20B) | `servidor` | `PRE-FIX (con bug)` | `pp` (t/s) | 68.8* | 68.2 | `(68.2 - 68.8) / 68.8 × 100` | **-0.87 %** | Ruido (< 5 %) |
| Pesado (20B) | `servidor` | `PRE-FIX (con bug)` | `tg` (t/s) | 12.0* | 11.3 | `(11.3 - 12.0) / 12.0 × 100` | **-5.83 %** | Marginal negativo (causado por bug) |
| Pesado (20B) | `servidor` | `POST-FIX` | `pp` (t/s) | 68.8* | 63.7 | `(63.7 - 68.8) / 68.8 × 100` | **-7.41 %** | Marginal negativo (5–10 %) |
| Pesado (20B) | `servidor` | `POST-FIX` | `tg` (t/s) | 12.0* | 12.8 | `(12.8 - 12.0) / 12.0 × 100` | **+6.67 %** | Marginal positivo (5–10 %) |
| Pesado (20B) | `servidor` | `POST vs PRE-FIX` | `tg` (t/s) | 11.3 (PRE-FIX) | 12.8 (POST-FIX) | `(12.8 - 11.3) / 11.3 × 100` | **+13.27 %** | Notorio (impacto directo del parche) |

*\*Nota:* Los valores de servidor vainilla (`109.8 / 18.0` y `68.8 / 12.0`) proceden del registro de la primera mitad de la sesión (sin archivo de salida crudo en `datos/salidas/`). En `llama-bench`, si se excluye además la rep. 1 en frío, el ligero pasa a `+0.15 %` (`pp512`) y `+1.65 %` (`tg128`), y el pesado a `-6.86 %` (`pp512`) y `+8.82 %` (`tg128`).

### 3.8.2 Variación entre repeticiones frente al umbral de 5 %

- **Vainilla ligero (`llama-bench`):** `pp512` varió `0.57 %` (`125.70–126.42`); `tg128` varió `4.56 %` (`19.47–20.37`), dentro del límite del 5 % (la rep. 1 fue la más baja).
- **SpeedIA ligero (`llama-bench`):** `pp512` varió `0.06 %`; `tg128` varió `2.65 %` (`19.85–20.39`), muy estable en las reps. 2 y 3 (`20.39 ± 0.02` idéntico).
- **Vainilla pesado (`llama-bench`):** `pp512` varió `1.25 %` (`85.61–86.69`); `tg128` varió `0.24 %` (`12.40–12.43`), estabilidad casi exacta.
- **SpeedIA pesado (`llama-bench`):** en las 3 repeticiones limpias (1, 2 y 4), `pp512` varió `0.87 %` (`80.58–81.28`) y `tg128` varió `1.78 %` (`13.45–13.69`), claramente por debajo del 5 %. Al incluir la rep. 3 contaminada (`10.96 ± 1.97 t/s`), la amplitud saltó a `20.25 %`.
- **Servidor pesado POST-FIX:** las 3 pasadas oscilaron entre `62.1–64.1 t/s` (`3.14 %`) en `pp` y `12.4–12.9 t/s` (`3.91 %`) en `tg`, ambas por debajo del 5 %.

### 3.8.3 Efecto del orden y del calor

- En **`llama-bench`**, las primeras repeticiones tendieron a ser ligeramente más bajas (lectura inicial desde disco / calentamiento de caché del SO) y las corridas 2 y 3/4 se mantuvieron estables sin tendencia descendente por calor (`throttling_detected: false` en `datos/bench_cache.json`).
- En **`servidor` POST-FIX pesado** (`datos/salidas/postfix_server_pesado.txt`), `tg` pasó de `12.9` → `12.8` → `12.4 t/s` (`-3.88 %` entre la pasada 1 y la 3), mientras `pp` subió de `62.1` → `63.7` → `64.1 t/s`. *Hipótesis:* la ligera caída de `tg` en la pasada 3 podría reflejar estabilización térmica de la CPU tras ~50 segundos de carga sostenida o actividad puntual de Windows, pero queda dentro del umbral de 5 % y sin ronda alternada no puede atribuirse de forma concluyente al calor.

### 3.8.4 Divergencia entre la medición del autotuner y la verificación independiente (`llama-bench`)

- Autotuner (`datos/bench_cache.json`, ensayo `-ngl 0`): `pp512 = 81.2049 t/s`, `tg128 = 13.7374 t/s`.
- Verificación independiente (`datos/salidas/speedia_pesado_1.md`, `2.md` y `4.md`, mediana): `pp512 = 80.73 t/s`, `tg128 = 13.51 t/s`.
- **Diferencia:** `-0.58 %` en `pp512` (`-0.47 t/s`) y `-1.66 %` en `tg128` (`-0.23 t/s`). Ambas están dentro del margen normal de ruido (< 2 %), por lo que la verificación independiente **valida** la medición del autotuner.

### 3.8.5 Respuestas a las 5 preguntas de la sección 7.4 del manual

1. **¿Mejoró `tg` al menos un 10 % en alguno de los dos modelos?**
   **No.** Frente a `llama.cpp` vainilla, `tg` cambió **+3.24 %** en el modelo ligero (`llama-bench`) y **+8.95 %** en el pesado (`llama-bench`, medianas limpias; **+6.67 %** en servidor POST-FIX frente a la referencia vainilla de sesión). Quedó en la franja marginal (5–10 %) en el pesado y en ruido (< 5 %) en el ligero. *(Sí superó el 10 % —concretamente +13.27 %— al comparar servidor POST-FIX contra servidor PRE-FIX afectado por el bug).*
2. **¿Mejoró más en el pesado que en el ligero, o al revés?**
   **Mejoró claramente más en el pesado** (`+8.95 %` en `llama-bench` y `+6.67 %` en servidor POST-FIX) que en el ligero (`+3.24 %` en `llama-bench`, `+1.11 %` en servidor PRE-FIX). *Hipótesis:* en el modelo denso de 3B el cuello de botella principal es el ancho de banda de la memoria DDR4-3200 compartida (que los valores por defecto de Vulkan ya saturan), mientras que en el MoE de 20B (`MXFP4_MOE`) las operaciones dispersas sobre la iGPU Radeon sin *matrix cores* ni `fp4` nativo introducen sobrecarga que desaparece al pasar las capas a CPU (`-ngl 0`).
3. **¿Qué cambió SpeedIA respecto al valor por defecto (hilos, capas, batch, MoE)? ¿Tiene sentido?**
   - En **ligero 3B:** mantuvo `ngl=auto` (Vulkan), fijó `-t 6 -b 2048 -ub 512 -fa on -lm mlock` y acotó el contexto del servidor a `-c 8192`. Tiene sentido práctico para controlar el consumo de RAM del servidor (`71 % → 30 %` reportado en sesión), aunque no aumente la velocidad bruta.
   - En **pesado 20B:** cambió `ngl` de `-1` (GPU integrada) a **`0` (solo CPU)**, fijó `-t 6 -b 2048 -ub 512 -fa on -lm mlock -c 8192` y dejó `cpu_moe = false`. Tiene sentido técnico en una APU con memoria unificada donde Vulkan no cuenta con aceleración `fp4` ni *matrix cores* (`datos/salidas/llama_version.txt`), intercambiando una leve pérdida en `pp` (`-6.85 %`) por mayor velocidad en `tg` (`+8.95 %`) y menor huella de memoria global (`69 % → 61 %`).
4. **¿Se notó la diferencia en la conversación real, aparte de los números?**
   **No medido.** La prueba opcional de chat web en `http://127.0.0.1:8080` (§5.3 del manual) no se ejecutó.
5. **¿Hubo errores, bloqueos o configuraciones que SpeedIA propuso y no funcionaron?**
   **Sí.** No hubo caídas de proceso ni OOM, pero se descubrió un bug crítico de integración (**P-01**): antes del commit `a0242ca`, `speedia-cli run` no leía `bench_cache.json` y lanzaba el servidor 20B sin `-ngl 0`, empeorando el rendimiento (`11.3 t/s`, `-5.83 %` frente a vainilla). También aparecieron avisos de recuperación de `restore.json` por PID muerto `17048` en `--dry-run`, ausencia del plan *High Performance* (Modern Standby) y un arranque lento (`27.80 s`) al combinar `-ngl 0` con `-lm mlock`.

---

## 3.9 Hallazgos y problemas

| ID | Severidad | Descripción corta | Dónde ocurrió | Estado |
| --- | --- | --- | --- | --- |
| P-01 | Alta | Bug de hidratación de perfiles en `speedia-cli`: `profile list`, `profile export` y `run` ignoraban `bench_cache.json` y revertían a heurística (`ngl=auto`) | `crates/speedia-cli/src/main.rs` (`profile list`, `run`) | **Corregido** en commit `a0242ca1f9c7afcb311ec96c61ce55c91f60e62f` |
| P-02 | Media | El informe de `bench` reporta `+22.8% gen` frente a su propia heurística (`11.2 t/s`), no frente a `llama.cpp` vainilla (`12.4 t/s`) | Salida de `speedia-cli bench` (`datos/salidas/speedia_bench_pesado.txt`) | Pendiente |
| P-03 | Media | El modelo ligero `Llama-3.2-3B-Instruct-Q4_K_M.gguf` no figura en `bench_cache.json` y aparece como `(builtin, heuristic)` en POST-FIX | `datos/bench_cache.json` y `profile list --model $LIGERO` | Pendiente |
| P-04 | Media | Tiempo de carga de `27.80 s` en 20B POST-FIX con `-ngl 0 -lm mlock` (vs `5.76 s` PRE-FIX) y uso de GPU de ~91–97 % durante el prompt pese a `-ngl 0` | `llama-server` ejecutado por `speedia-cli run` (`capturas/11_server_postfix_pesado_en_ejecucion.jpg`, `capturas/12_server_postfix_pesado_resultados.jpg`) | Pendiente |
| P-05 | Baja | Entrada obsoleta en `restore.json` (`PID 17048`) detectada tras el cierre/reinicio y avisada en `--dry-run` | `speedia-cli run --dry-run` (`datos/salidas/postfix_dryrun_gpt-oss-20b-MXFP4.txt` y `datos/salidas/postfix_dryrun_Llama-3.2-3B-Instruct-Q4_K_M.txt`) | Observado (mecanismo de recuperación) |
| P-06 | Baja | Plan de energía *High Performance* ausente en Windows Modern Standby (nota informativa repetida en cada `run`) | `speedia-cli run` (`datos/salidas/postfix_dryrun_gpt-oss-20b-MXFP4.txt` y `datos/salidas/postfix_dryrun_Llama-3.2-3B-Instruct-Q4_K_M.txt`) | Limitación del SO (esperado) |
| P-07 | Baja | Advertencias de `llama-server` sobre seguridad CORS/API key y atributos de tokens especiales del modelo `gpt-oss-20b` | `stderr` de `llama-server` (`capturas/06_cli_prefix_dryrun_y_run_sin_ngl0.png`) | Observado (comportamiento de `llama.cpp`) |

### Detalle de cada hallazgo

#### P-01 — Bug de hidratación de perfiles en `speedia-cli` (Alta — Corregido)
- **Qué se esperaba:** tras guardar `"gpu_layers": 0` en `bench_cache.json` para `builtin:fast` y `builtin:long_context`, `profile list --model $PESADO` debía mostrar `ngl=0` y `run $PESADO --profile builtin:fast` debía invocar `llama-server.exe` con `-ngl 0`.
- **Qué ocurrió:** `profile list` mostró `ngl=auto` y `run` omitió `-ngl 0`, lanzando el modelo en Vulkan (`GPU 96.1 %`, `tg = 11.3 t/s`, `-5.83 %` frente a vainilla).
- **Reproducción (PRE-FIX, commit `61d29b7`):**
  ```powershell
  cargo run -p speedia-cli -- profile list --model $PESADO
  cargo run -p speedia-cli -- run $PESADO --profile builtin:fast --port 8080 --dry-run
  ```
- **Salida literal (PRE-FIX, `datos/salidas/prefix_profile_list_pesado.txt` y `datos/salidas/prefix_dryrun_y_run_pesado.txt`):**
  ```text
  Active profile: builtin:long_context
    [builtin:fast] Fast (builtin) - ctx=8192 threads=6 ngl=auto
  * [builtin:long_context] Long Context (builtin) - ctx=32768 threads=6 ngl=auto
    [builtin:lightweight] Lightweight (builtin) - ctx=2048 threads=3 ngl=auto

  Command: C:\Users\<USER>\AppData\Local\SpeedIA\SpeedIA\data\engines\llama.cpp\b13091-vulkan\llama-server.exe -m C:\Modelos\gpt-oss-20b-MXFP4.gguf --host 127.0.0.1 --port 8080 -t 6 -c 8192 -b 2048 -ub 512 -fa on -lm mlock
  ```
- **Causa raíz confirmada:** en `crates/speedia-cli/src/main.rs` (líneas 622 y 677 antes del parche, `capturas/10_busqueda_resolve_builtin_profiles.png`), tanto `resolve_profile_config_by_id` como `ProfileCommand::List` llamaban directamente a `resolve_builtin_profiles(...)` sin consultar `BenchCacheStore::find_for_environment`, a pesar de que `bench_cache.json` sí contenía `"gpu_layers": 0`.
- **Corrección aplicada:** commit `a0242ca1f9c7afcb311ec96c61ce55c91f60e62f` añadió auxiliares compartidos (`hydrate_builtin_profiles_from_report`, `BenchCacheIdentity`, `resolve_builtin_profiles_with_cache`) entre `speedia-core`, `speedia-engine`, `speedia-app` y `speedia-cli`, e incorporó etiquetas visibles `source: cache|heuristic|custom`. Validado en POST-FIX (`12.8 t/s`, `+13.27 %` sobre PRE-FIX).

#### P-02 — Porcentaje de mejora del informe `bench` puede inducir a error (Media — Pendiente)
- **Qué ocurrió:** `speedia-cli bench` imprimió:
  ```text
  Result: ~13.7 tok/s gen | 81.2 tok/s prompt (freshly benchmarked)
  Baseline (6.6 heuristic): 11.2 tok/s gen | 81.8 tok/s prompt | Delta: +22.8% gen (tuned improvement)
  ```
- **Impacto:** la línea base heurística de SpeedIA (`11.1892 t/s`) arrancó más lenta que `llama-bench` vainilla (`12.40 t/s`), haciendo que la ganancia parezca `+22.8 %` cuando la ganancia real contra `llama.cpp` por defecto es `+8.95 %`.
- **Causa (*hipótesis*):** el baseline interno del autotuner habilita `-fa on` y `-t 6` junto con `ngl=auto`, combinación que en Vulkan sobre esta iGPU rinde peor que el defecto de `llama-bench` para `gpt-oss-20b`.

#### P-03 — Ausencia del modelo ligero `3B` en `bench_cache.json` (Media — Pendiente)
- **Qué ocurrió:** al ejecutar `profile list --model $LIGERO` en POST-FIX (`datos/salidas/postfix_profile_list_Llama-3.2-3B-Instruct-Q4_K_M.txt`), devolvió `(builtin, heuristic)` porque `datos/bench_cache.json` solo tiene 1 entrada (`gpt-oss-20b`).
- **Causa (*hipótesis*):** el autoajuste del 3B agotó su presupuesto de tiempo antes de persistir una entrada completa en caché, o la entrada no se escribió al ejecutarse bajo condiciones previas. No se cuenta con el log crudo de `bench` del 3B para confirmarlo con certeza.

#### P-04 — Tiempo de arranque de `27.80 s` y actividad de GPU en prompt con `-ngl 0` (Media — Pendiente)
- **Qué ocurrió:** al aplicar `-ngl 0` en el servidor POST-FIX del 20B (`capturas/11_server_postfix_pesado_en_ejecucion.jpg`, `capturas/12_server_postfix_pesado_resultados.jpg`, `datos/salidas/postfix_server_pesado.txt`), el servidor tardó `27.80 s` en llegar a `listening` (frente a `5.76 s` en PRE-FIX) y el Administrador de tareas mostró ~`91.1 %` de GPU en `llama-server` (`97 %` global) durante el procesamiento del prompt.
- **Causa (*hipótesis*):** (a) `-lm mlock` junto con `no_mmap: true` obliga a leer y bloquear en RAM física los `11.27 GiB` del archivo antes de escuchar en el puerto; (b) aunque `-ngl 0` mantiene las capas en CPU, el binario compilado con Vulkan mantiene inicializado el dispositivo Radeon para buffers/operaciones auxiliares si no se pasa `--device none`.

#### P-05, P-06 y P-07 — Advertencias literales observadas (Baja)

*Advertencias de `speedia-cli` (`datos/salidas/postfix_dryrun_gpt-oss-20b-MXFP4.txt`):*
```text
Notice: detected pending restore journal entries from a previous unexpected shutdown.
  Warning (DryRunSimulated): Dry-run mode active: simulated startup recovery without modifying Windows or restore.json.
Startup recovery (dry_run=true, recovered=false, remaining_entries=1):
  [dry-run] Would remove stale process priority entry for dead PID 17048.
Safety note (PowerPlanMissing): No High Performance power plan exists on this system (Modern Standby); keeping current power plan.
Safety note (DryRunSimulated): Dry-run mode active: simulated system changes without modifying Windows or writing restore.json.
```

*Advertencias de `llama-server` (`datos/salidas/prefix_dryrun_y_run_pesado.txt`, `capturas/06_cli_prefix_dryrun_y_run_sin_ngl0.png`):*
```text
[Stderr] 0.00.085.958 W srv  server_setup: security: no API key is set and CORS allows all origins (see https://github.com/ggml-org/llama.cpp/pull/25655)
[Stderr] 0.00.898.551 W load: setting token '<|constrain|>' (200003) attribute to USER_DEFINED (16), old attributes: 8
[Stderr] 0.00.898.798 W load: setting token '<|message|>' (200008) attribute to USER_DEFINED (16), old attributes: 8
[Stderr] 0.00.900.160 W load: setting token '<|channel|>' (200005) attribute to USER_DEFINED (16), old attributes: 8
[Stderr] 0.00.900.163 W load: setting token '<|start|>' (200006) attribute to USER_DEFINED (16), old attributes: 8
[Stderr] 0.00.900.178 W load: special_eog_ids contains both '<|return|>' and '<|call|>', or '<|calls|>' and '<|flush|>' tokens, removing '<|end|>' token from EOG list
```

*Warnings registrados en el planificador (`datos/bench_cache.json`):*
```text
kv_estimate_is_upper_bound: KV cache estimate is an upper bound before engine-specific memory optimizations.
sliding_window_reduces_actual_kv: Model uses sliding window attention (128); actual KV usage can be lower.
integrated_gpu_shared_memory: Integrated GPU shares system RAM; unified memory capacity governs total fit.
```

---

## 3.10 Observaciones de hardware

| Escenario | Memoria proceso `llama-server` | Memoria total del sistema | Uso CPU (`llama-server` / total) | Uso GPU (`llama-server` / total) | Tiempo de carga | Fuente |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| Ligero 3B — Vainilla servidor | 14.2 GB* | 71 %* | no medido | no medido | 7.4 s* | Registro de sesión previa (sin captura) |
| Ligero 3B — SpeedIA PRE-FIX | ~1.17 GB* | 30 %* | no medido | no medido | 1.5 s* | Registro de sesión previa (sin captura) |
| Pesado 20B — Vainilla servidor | 13.9 GB* | 69 %* | no medido | no medido | no medido | Registro de sesión previa (sin captura) |
| Pesado 20B — SpeedIA PRE-FIX (con bug) | `873.5 MB` (activo) / `851.8 MB` (reposo) | `58 %` | `2.4 %` / `4 %` (reposo) | `96.1 %` / `98 %` (activo) | `5.76 s` | `capturas/04_server_prefix_pesado_en_ejecucion.jpg`, `capturas/05_server_prefix_pesado_resultados.jpg`, `capturas/06_cli_prefix_dryrun_y_run_sin_ngl0.png` |
| Pesado 20B — SpeedIA POST-FIX (`-ngl 0`) | `11,831.6 MB` (activo) / `11,823.3 MB` (reposo) | `61 %` | `33.7 %` / `43 %` (activo) | `~91.1 %` / `97 %` (activo) | `27.80 s` | `capturas/11_server_postfix_pesado_en_ejecucion.jpg`, `capturas/12_server_postfix_pesado_resultados.jpg` |

- **Comportamiento de memoria compartida en UMA:** en PRE-FIX (`ngl=auto`), el Administrador de tareas solo atribuyó `~852–874 MB` al proceso `llama-server`, ocultando los ~`11.3 GiB` del modelo dentro de la memoria compartida de la GPU integrada (aunque sí se reflejaban en el `58 %` global). En POST-FIX (`-ngl 0`), el consumo real (`11,831.6 MB`) aparece directamente en la columna de memoria del proceso.
- **Temperatura y ruido del ventilador:** no medidos con sensores ni reportados en °C; `datos/bench_cache.json` registró `throttling_detected: false` durante los ~20 minutos de autoajuste del 20B.
- **Archivo de paginación de Windows (*pagefile*):** no medido directamente. *Hipótesis:* dado que la RAM global máxima observada en el 20B con SpeedIA fue `61 %` (con ~12 GiB libres sobre 32 GiB instalados) y el rendimiento se mantuvo estable en `12.4–12.9 t/s`, no hubo indicios de paginación intensiva a disco.

---

## 3.11 Qué no se probó

- **La aplicación de escritorio de SpeedIA** (ventana principal, botón Optimizar, modos Simple y Avanzado, bandeja del sistema, banners de aviso, cancelación y reanudación de un autoajuste).
- **Instaladores** (NSIS y MSI) y **modo portable** (se ejecutó siempre `cargo run -p speedia-cli` en compilación `dev`).
- **Descarga del motor desde la interfaz** y su flujo de aceptación con SHA-256 visible.
- **Prueba cualitativa de chat web** (`http://127.0.0.1:8080`, §5.3 del manual).
- **Servidor POST-FIX del modelo ligero** (`Llama-3.2-3B-Instruct-Q4_K_M.gguf`) y **ronda alternada térmica POST-FIX** (`vainilla → SpeedIA → vainilla → SpeedIA`, §3.7.4).
- **Otros objetivos/perfiles en servidor:** `builtin:long_context` (32K, KV `q8_0`) y `builtin:lightweight` (3 hilos, 2K).
- **Más de un modelo por categoría de tamaño**, escenarios en batería (`power_state: battery`), ni **otros sistemas operativos** (Linux, macOS).
- **Verificación oficial del SHA-256 remoto de `gpt-oss-20b-MXFP4.gguf`** en Git LFS de Hugging Face.

---

## 3.12 Conclusiones y siguientes pasos

### Conclusión principal

Respaldado por la tabla de la sección 3.2, **SpeedIA no produjo una mejora notoria (> 10 %) en velocidad bruta frente a `llama.cpp` vainilla** en este equipo (`AMD Ryzen 5 7530U`, 32 GB DDR4-3200, Radeon integrada): en el modelo ligero `3B` la diferencia cayó dentro del ruido (`+0.23 % pp`, `+3.24 % tg`), y en el modelo pesado `20B MoE` logró una **mejora marginal positiva en generación (`+8.95 %` en `llama-bench`, `+6.67 %` en servidor POST-FIX)** a cambio de una caída marginal en lectura de prompt (`-6.85 %` / `-7.41 %`). Sin embargo, **sí quedó validado un valor práctico claro** en dos frentes: (1) evitar la reserva excesiva de memoria del servidor por defecto acotando el contexto (`71 % → 30 %` en 3B; `69 % → 61 %` en 20B), y (2) descubrir automáticamente una configuración contraintuitiva (`-ngl 0` en un MoE sobre iGPU Vulkan) que un usuario difícilmente probaría de entrada.

### Qué quedó validado y qué no

- **Validado:** motor de autoajuste del 20B (`bench_cache.json` coincide con verificación independiente `llama-bench` dentro de `< 1.7 %`), detección y corrección del bug P-01 en `speedia-cli` (hidratación verificada en `profile list`, `--dry-run`, servidor POST-FIX y 215 tests del workspace).
- **No validado:** mejora sostenida del 20B en ronda alternada térmica, persistencia de caché del modelo ligero `3B`, experiencia en chat real y todo el flujo de la aplicación de escritorio.

### Recomendaciones ordenadas por prioridad

1. **Completar la ronda alternada POST-FIX (§3.7.4)** en el modelo pesado (`vainilla → SpeedIA → vainilla → SpeedIA`) y re-ejecutar `bench` en el ligero `3B` para confirmar por qué no se persistió en `bench_cache.json` (P-03).
2. **Corregir la transparencia del reporte de `bench` (P-02):** aclarar explícitamente que el delta `+22.8 %` es contra la heurística interna de SpeedIA (no contra valores por defecto de `llama.cpp`), o añadir un baseline sin flags extra.
3. **Revisar `-lm mlock` / `no_mmap` y `--device none` en perfiles solo-CPU (`-ngl 0`) (P-04):** evaluar si desactivar `mlock` recorta el tiempo de arranque de `27.80 s` sin perder velocidad de generación y si `--device none` evita el uso residual de GPU durante el prompt.
4. **Ejecutar la batería de pruebas de interfaz de escritorio** detallada a continuación.

### Lista de pruebas de interfaz pendientes

| Prueba | Estado |
| --- | --- |
| Abrir la app (instalada y portable): arranca sin banners inesperados | No probado |
| Segunda instancia: se impide | No probado |
| Descargar el motor desde la interfaz, con aceptación en un paso aparte y SHA-256 visible | No probado |
| Seleccionar un modelo y ver el planificador (cabe o no) | No probado |
| Optimizar desde la interfaz, con progreso y cancelación | No probado |
| Reanudar un autoajuste cancelado | No probado |
| Lanzar con un perfil y comprobar el comando mostrado | No probado |
| Cerrar la ventana con el motor activo: aviso en la bandeja | No probado |

---

## 3.13 Índice de capturas

| # | Archivo | Qué muestra | Transcripción de lo importante |
| ---: | --- | --- | --- |
| 1 | `capturas/01_speedia_bench_pesado.png` | Salida completa de `speedia-cli bench` para `gpt-oss-20b-MXFP4.gguf` | `Autotuning 'gpt-oss-20b' (MXFP4_MOE) \| goal: Fast \| budget: 1200s`; `Result: ~13.7 tok/s gen \| 81.2 tok/s prompt`; `Baseline (6.6 heuristic): 11.2 tok/s gen \| 81.8 tok/s prompt \| Delta: +22.8% gen`; `[builtin:fast] -t Some(6) -c Some(8192) -ngl Some(0) -b Some(2048) -ub Some(512)` |
| 2 | `capturas/02_llama_bench_speedia_pesado_1a3.png` | Tres corridas independientes de `llama-bench` con `-t 6 -ngl 0 -b 2048 -ub 512 -fa on` (`speedia_pesado_1..3.md`) | Corrida 1: `pp512 80.58 ± 1.65`, `tg128 13.45 ± 0.39`; Corrida 2: `pp512 81.28 ± 0.91`, `tg128 13.69 ± 0.15`; Corrida 3 (contaminada por navegador): `pp512 78.33 ± 1.96`, `tg128 10.96 ± 1.97` |
| 3 | `capturas/03_llama_bench_speedia_pesado_4.png` | Cuarta corrida limpia de reemplazo en `llama-bench` (`speedia_pesado_4.md`) | `gpt-oss 20B MXFP4 MoE`, `ngl 0`, `fa 1`, `pp512 80.73 ± 1.49`, `tg128 13.51 ± 0.06`, `build: 7c02357ab (13091)` |
| 4 | `capturas/04_server_prefix_pesado_en_ejecucion.jpg` | Servidor PRE-FIX pesado (20:02:57) en ejecución junto al Administrador de tareas y resultados cliente | Task Manager: Memoria global `58%`, GPU global `98%`; `llama-server` Memoria `873.5 MB`, GPU `96.1%`. Ventana cliente derecha muestra 3B PRE-FIX (`110.8/18.2`, `112.0/18.3`, `112.1/17.9`) y pasada 1 del 20B PRE-FIX (`pp 48.0 t/s \| tg 11.1 t/s`) |
| 5 | `capturas/05_server_prefix_pesado_resultados.jpg` | Servidor PRE-FIX pesado (20:03:32) al concluir las 3 pasadas | Task Manager: CPU `4%`, Memoria `58%`, GPU `1%`; `llama-server` Memoria `851.8 MB`, CPU `2.4%`, GPU `0%`. Cliente 20B PRE-FIX: `1 \| pp 48.0 \| tg 11.1`, `2 \| pp 68.4 \| tg 11.3`, `3 \| pp 68.2 \| tg 11.3` |
| 6 | `capturas/06_cli_prefix_dryrun_y_run_sin_ngl0.png` | Consola PRE-FIX de `run --dry-run` y `run` del modelo pesado evidenciando la omisión de `-ngl 0` | `Command: ...llama-server.exe -m C:\Modelos\gpt-oss-20b-MXFP4.gguf --host 127.0.0.1 --port 8080 -t 6 -c 8192 -b 2048 -ub 512 -fa on -lm mlock` (sin `-ngl 0`); `PID 15464`; `listening` en `0.05.758.229`; advertencias CORS y tokens especiales |
| 7 | `capturas/07_cli_prefix_profile_list_ngl_auto.png` | Salida PRE-FIX de `speedia-cli profile list --model $PESADO` | `Active profile: builtin:long_context`; `[builtin:fast] ctx=8192 threads=6 ngl=auto`; `[builtin:long_context] ctx=32768 threads=6 ngl=auto`; `[builtin:lightweight] ctx=2048 threads=3 ngl=auto` |
| 8 | `capturas/08_appdata_archivos_speedia.png` | Listado de archivos persistentes de SpeedIA en `AppData\Local\SpeedIA` con fechas | `bench_cache.json` (`11/12/2026 07:45:42 p. m.`), `installed_engines.json` (`08/12/2026`), `profiles.json` (`09/12/2026 04:03:31 p. m.`), `restore.json` (`11/12/2026 08:01:32 p. m.`) |
| 9 | `capturas/09_profiles_json_y_busqueda.png` | Contenido de `profiles.json` confirmando que no almacena parámetros afinados de `builtin:*` | `{"schema": "speedia.profile_store.v1", "active_profile_id": "builtin:long_context", "custom_profiles": []}` |
| 10 | `capturas/10_busqueda_resolve_builtin_profiles.png` | Búsqueda en código Rust de llamadas a `resolve_builtin_profiles` | Coincidencias en `crates\speedia-cli\src\main.rs:622` y `:677`, confirmando que la CLI no consultaba `bench_cache.json` |
| 11 | `capturas/11_server_postfix_pesado_en_ejecucion.jpg` | Servidor POST-FIX pesado (21:10:03) tras reinicio, en ejecución con `-ngl 0` hidratado desde caché | Task Manager: CPU `43%`, Memoria `61%`, GPU `97%`; `llama-server` CPU `33.7%`, Memoria `11,831.6 MB`, GPU `~91.1%`. Cliente: pasadas 1 (`62.1 / 12.9`) y 2 (`63.7 / 12.8`). Logs: `listening` en `0.27.798.599`, `PID: 17048` |
| 12 | `capturas/12_server_postfix_pesado_resultados.jpg` | Servidor POST-FIX pesado (21:10:22) al concluir las 3 pasadas | Task Manager: Memoria `61%`, `llama-server` Memoria `11,823.3 MB`, CPU `0%`, GPU `0%`. Cliente: `1 \| pp 62.1 \| tg 12.9`, `2 \| pp 63.7 \| tg 12.8`, `3 \| pp 64.1 \| tg 12.4` (561 tok / 128 tok) |
| 13 | `capturas/13_recoleccion_evidencia_sha256.png` | Ejecución del script de recolección de evidencia calculando SHA-256 de los `.gguf` | Generación de `entorno_y_git.txt`, `llama_version.txt` y cálculo en progreso de `modelos_sha256.txt` |
| 14 | `capturas/14_recoleccion_evidencia_zip_completado.png` | Finalización del script de recolección creando `C:\Modelos\evidencia_local.zip` | Copia de resultados, `bench_cache.json`, salidas POST-FIX (`profile list`, `--dry-run`) y salida `Listo: C:\Modelos\evidencia_local.zip` |
