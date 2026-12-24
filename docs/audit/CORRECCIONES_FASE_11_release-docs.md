# SpeedIA — Correcciones · Fase 11: Release, accesibilidad, textos y documentación

> Lee `CORRECCIONES_00_REGLAS.md`, `CORRECCIONES_E78_00_DECISIONES.md`, `CORRECCIONES_ESTADO.md` (en `docs/audit/`) y `docs/plan/PROGRESO.md`. Ejecuta solo esta fase, en el orden de la tabla. El detalle de cada hallazgo (archivo, línea, evidencia y recomendación) está en su informe.

| Orden | ID | Severidad | Hallazgo |
| :---: | --- | --- | --- |
| 1 | `H6-01` | Media | `release.yml` sin ensayo, sin comprobaciones previas ni verificación completa de artefactos |
| 2 | `H6-06` | Media | Scripts de empaquetado: versión de respaldo insegura, comillas invertidas perdidas y `depends: []` |
| 3 | `H6-04` | Media | Accesibilidad: trampa de foco rota en el asistente, tooltips y anuncios ARIA |
| 4 | `H6-08` | Baja | Textos ligados a Windows/llama.cpp y errores sin localizar ni sanear |
| 5 | `H6-09` | Baja | Duplicación de lógica de seguridad y archivos muy grandes |
| 6 | `H6-10` | Informativa | Licencia sobrante en `deny.toml` |
| 7 | `H6-05` | Media | La documentación promete más de lo que el código hace |
| 8 | `H4-11` | Informativa | `SECURITY.md` y `docs/WEB_PANEL.md` divergen del código |

## Instrucciones

- **`H6-01`** (`docs/audit/AUDITORIA_pasada_6.md`): Aplica D46: entrada `dry_run`, trabajo previo de comprobaciones y verificación de que están todos los artefactos esperados.
- **`H6-06`** (`docs/audit/AUDITORIA_pasada_6.md`): Aplica la recomendación en los tres scripts.
- **`H6-04`** (`docs/audit/AUDITORIA_pasada_6.md`): Aplica la recomendación y añade pruebas de teclado que fallen hoy.
- **`H6-08`** (`docs/audit/AUDITORIA_pasada_6.md`): Mensajes neutrales y `formatUserError` donde indica el informe.
- **`H6-09`** (`docs/audit/AUDITORIA_pasada_6.md`): Solo unifica el cliente HTTP loopback y el lector acotado. **No** dividas los archivos grandes (D47).
- **`H6-10`** (`docs/audit/AUDITORIA_pasada_6.md`): Retírala si ninguna dependencia la requiere.
- **`H6-05`** (`docs/audit/AUDITORIA_pasada_6.md`): Aplica D45 y corrige cada afirmación que lista el informe. Hazlo **al final**, cuando el código ya esté corregido.
- **`H4-11`** (`docs/audit/AUDITORIA_pasada_4.md`): Sincroniza junto con H6-05.

## Aceptación

- Un ensayo de `release.yml` construye todo sin publicar nada.
- La release `v0.2.0` adjunta solo los artefactos de Windows.
- El asistente se recorre completo con teclado.
- README, `SECURITY.md` y `docs/WEB_PANEL.md` coinciden con el código.
- Cada corrección tiene una prueba que falla antes y pasa después; batería completa en verde (`fmt`, `clippy -D warnings` y `-D clippy::unwrap_used`, `test`, `deny`, `audit`, y en `ui/` `typecheck`, `test`, `build`, `npm audit`).

## Al terminar

Actualiza `CORRECCIONES_ESTADO.md` y `PROGRESO.md`, haz commit, entrega el reporte y **detente**. Sin push ni etiquetas.
