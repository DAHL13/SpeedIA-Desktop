# SpeedIA — README Screenshots (Decision D31)

All 8 application screenshots in this folder (plus the GitHub social preview banner) were captured from the `v0.2.2` production `ui/dist/` bundle under SpeedIA's strict CSP (`style-src 'self'`) using real hardware and benchmark measurements from [`docs/pruebas/REPORTE_PRUEBAS_SpeedIA.md`](../pruebas/REPORTE_PRUEBAS_SpeedIA.md) (no PII, redacted `--api-key`, no active tokens). See [`README.md`](../../README.md) and [`README.es.md`](../../README.es.md).

## Required Screenshots

| Path | Recommended Size | What to Capture |
| --- | --- | --- |
| `docs/img/wizard-hardware.png` | `1280×800` | First-Run Wizard Step 1 (hardware summary, `Copy hardware profile (SpeedIA Web)`, and `v0.2.2` header backdrop). |
| `docs/img/simple-mode-overview.png` | `1280×900` | Simple Mode unified screen showing the `v0.2.2` hero, `llama.cpp` / `Ollama` engine readiness bar, and embedded Model Explorer. |
| `docs/img/simple-mode-optimize-result.png` | `1280×900` | Completed **Optimize** result displaying goal cards (`Fast`, `Long Context`, `Lightweight`), plain-language `tokens/s`, measured vs. estimated tags, and comparison against `llama.cpp` defaults. |
| `docs/img/simple-mode-launch.png` | `1280×850` | Simple Mode Step 3 (**Launch Server**) while `llama-server` is running on `127.0.0.1`, showing **Open Chat UI**, **Copy API key** (`SPD-01`), **Copy URL**, verified generated command with `--api-key [REDACTED]`, and engine logs. |
| `docs/img/advanced-catalog-tooltips.png` | `1280×900` | Advanced Mode parameter catalog showing the **Changes vs Selected Profile** diff table, risk badges, and an open parameter tooltip popover. |
| `docs/img/engine-router-bridge.png` | `1280×900` | Advanced Mode **Server Launch & Lifecycle** showing default `--api-key` protection (`Require API key on llama-server`), the opt-in **Local SpeedIA Router bridge** (`Active`, `SpeedIA Router detected`, `Session file active`), **API key active** / **Copy API key**, and engine logs. |
| `docs/img/model-explorer-telemetry.png` | `1280×900` | Live Telemetry panel expanded while `llama-server` is running (CPU, RAM, live `tok/s`, GPU/temperature cards, and bounded history chart). |
| `docs/img/web-panel-local.png` | `1280×850` | Local Web Panel (`http://127.0.0.1:<port>/`) open in a browser after token-cookie redirect (`SpeedIA v0.2.2`), showing engine status, authenticated `/chat/` **Open Chat UI** action, and opaque model/profile controls. |
| `docs/img/social-preview.png` | `1280×640` | GitHub repository Open Graph social preview card featuring the official `Orbital-S` lockup, `Orbi` mascot, `v0.2.2` version tag, and framed dark-mode UI screenshot. |

## Privacy & Capture Checklist

- Avoid showing personal usernames or private folder paths where possible (use clean paths such as `C:\Models`).
- **Never** capture the one-time `?t=<token>` URL from the desktop Web Panel settings card while the server is still active (rotate the token immediately if captured, or leave the link ungenerated/masked), and ensure `--api-key` appears only as `[REDACTED]` in commands and logs.
- Save PNG files with lossless compression and standard sRGB color profile.
