# SpeedIA — README Screenshots (Decision D31)

All 6 screenshots in this folder were captured from the production `ui/dist/` bundle under SpeedIA's strict CSP (`style-src 'self'`) using real hardware and benchmark measurements from [`docs/pruebas/REPORTE_PRUEBAS_SpeedIA.md`](../pruebas/REPORTE_PRUEBAS_SpeedIA.md) (no PII, no active tokens). See [`README.md`](../../README.md) and [`README.es.md`](../../README.es.md).

## Required Screenshots

| Path | Recommended Size | What to Capture |
| --- | --- | --- |
| `docs/img/wizard-hardware.png` | `1280×800` | First-Run Wizard Step 1 (hardware summary) or Step 2 (engine SHA-256 & acceptance checkbox). |
| `docs/img/simple-mode-overview.png` | `1280×900` | Simple Mode unified screen showing the embedded Model Explorer, goal cards (`Fast`, `Long Context`, `Lightweight`), and the **Optimize** button. |
| `docs/img/simple-mode-optimize-result.png` | `1280×900` | Completed **Optimize** result displaying plain-language `tokens/s`, measured vs. estimated tags, comparison against `llama.cpp` defaults, generated command, and **Open Chat UI** link. |
| `docs/img/advanced-catalog-tooltips.png` | `1280×900` | Advanced Mode parameter catalog showing risk badges, parameter tooltip popover, and the **Changes vs Selected Profile** diff table. |
| `docs/img/model-explorer-telemetry.png` | `1280×900` | Live Telemetry panel expanded while `llama-server` is running (CPU, RAM, live `tok/s`, GPU/temperature cards, and bounded history chart). |
| `docs/img/web-panel-local.png` | `1280×850` | Local Web Panel (`http://127.0.0.1:<port>/`) open in a browser after token-cookie redirect, showing engine status, opaque model/profile controls, live telemetry, and logs. |

## Privacy & Capture Checklist

- Avoid showing personal usernames or private folder paths where possible (or use a clean path such as `C:\Models`).
- **Never** capture the one-time `?t=<token>` URL from the desktop Web Panel settings card while the server is still active (rotate the token immediately if captured, or mask the token field).
- Save PNG files with lossless compression and standard sRGB color profile.
