# SpeedIA — Backlog de auditoría

Hallazgos de severidad baja o informativa que la verificación final (`AUDITORIA_verificacion.md`, commit `2b05fde`) dejó abiertos y que **no se corrigen en la Fase 4**. Se pueden convertir en *issues* de GitHub y atender después de la Etapa 7. Las ubicaciones exactas están en la sección 3 del informe de verificación; los residuales de `H-04`, `H-09`, `H-10` y los de las tablas de las pasadas 2 y 3 están en la sección 2.

## Bajos

| Origen | Tema | Ubicación |
| --- | --- | --- |
| `H-08` | El fallback de `--list-devices` descarta `cancel_flag` y timeout y cae a `["cpu"]` antes de comprobar la cancelación | `crates/speedia-engine/src/bench.rs` 160-169; `tuner.rs:1465` |
| `H-11` | Con `idle_timeout_secs = Some(1)` el servidor puede descargarse tras el primer `401/404/501` si el segundo sondeo tarda ≥ 1 s | `manager.rs` 1054-1125; `src-tauri/src/lib.rs:2359` |
| `H2-10` | Las comillas simples no neutralizan metacaracteres de `cmd.exe`; faltan llamadas a `sanitizeDisplayText` en el modo Avanzado y en varios paneles | `engine_config.rs` 584-588; `App.tsx` y paneles de `ui/src/` |
| `H3-15` | `formatTunerWarning` no localiza 3 familias de avisos (timeout por ensayo, fallo al guardar checkpoint, cuarentena) | `ui/src/utils/localize.ts` 331-389; `tuner.rs` 2038, 1638, 1077-1083, 1304-1308 |
| `H3-13` | `cli_e2e` usa el `%APPDATA%` real; faltan pruebas en disco de límites de tamaño y cuarentena de `bench_cache.json`/`tuner_checkpoint.json` | `crates/speedia-cli/tests/cli_e2e.rs` 74-120; `tuner.rs` 3697-3780 |
| `H2-09` | ~~`package-windows.ps1` conserva un fallback de archivo único cuando `*$Version*` no coincide~~ (Resuelto en `9983fcd`) | `scripts/package-windows.ps1` |
| `H2-11` | ~~`THIRD_PARTY_LICENSES.txt` sin generación determinista en CI~~ (Resuelto con `scripts/generate-third-party-licenses.py --check` en CI/Release); revisar `rustls::crypto::ring` y `tar` cuando exista `0.4.47` | `THIRD_PARTY_LICENSES.txt`; `Cargo.lock` |
| `H3-10` | iGPUs recientes sin coincidencia DXGI (por ejemplo, Intel Arc o Radeon 8060S) se clasifican como `Dedicated` por VRAM | `hardware.rs` 391-435 y 608-616; `windows.rs` 766-835 |
| `H3-06` | `config_bench_signature` omite `ctx_size`; `find_max_context` ignora `forced_gpu_layers` | `tuner.rs` 2810, 3131-3149; `planner.rs` 281-291 |
| `H3-04` (residual) | Para modelos MoE con RAM libre en la franja de ~25.5 a 29 GiB, el planificador recomienda `--cpu-moe` pero deja `plan.{fits,status,ram,vram}` calculados con el reparto sin `--cpu-moe`. No hay prueba que ejercite esa franja (los tests saltan de 20 a 48 GiB). | `crates/speedia-core/src/planner.rs` 293-358, 438-451 |
| `H5-11` (residual) | `show_fatal_startup_error` solo abre diálogo modal nativo (`MessageBoxW`) en Windows; en Linux/macOS sin consola los errores fatales previos a la ventana se registran únicamente en `tracing`/stderr (evitando invocar `osascript` o añadir crates extra antes de la v0.2.0). | `src-tauri/src/lib.rs` (`show_fatal_startup_error`) |

## Informativos

- `launch_with_profile` persiste `active_profile_id` antes de confirmar que el perfil `custom:*` existe o que `config_override` es válido (`src-tauri/src/lib.rs` 1777-1790).
- `start_autotune` emite `engine://status` y `system://safety-updated` duplicados tras `manager.stop()` (`lib.rs` 2058-2062).
- El botón queda deshabilitado sin `missingSha256Warning` cuando solo falta el SHA-256 del `companion_asset` (`EnginePanel.tsx` 355-359; `SimpleModePanel.tsx` 385-389).
- En el tuner, la iGPU usa `n_layer` sin `+1`, `Unknown` usa `4.85` bpw frente a `16.0` del planificador, `est_total_trials` suma `4` en lugar de `5`, y `BenchCacheKey` en TypeScript omite los 3 campos nuevos (`tuner.rs` 722-724, 1546, 2938-2942; `ui/src/types/speedia.ts` 709-716).
- El test de `ci.yml` comprueba `persist-credentials: false` por archivo y no por cada paso `actions/checkout` (`src-tauri/src/lib.rs` 3276-3306).
