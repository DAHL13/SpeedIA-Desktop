# SpeedIA — README Screenshot Placeholders (Decision D31)

Per Decision **D31**, screenshot images are **not** fabricated or committed as synthetic placeholders. Capture real screenshots on Windows from a live SpeedIA desktop + local web panel session and place them at the exact paths below so the links in [`README.md`](../../README.md) and [`README.es.md`](../../README.es.md) render automatically.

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
