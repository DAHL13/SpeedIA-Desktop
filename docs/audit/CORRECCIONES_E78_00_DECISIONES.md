# SpeedIA — Correcciones de las etapas 7 y 8: decisiones

Lee antes `docs/audit/CORRECCIONES_00_REGLAS.md` (reglas de trabajo y formato del reporte; sus reglas siguen valiendo). Origen: `AUDITORIA_pasada_4.md`, `_5.md` y `_6.md`: **34 hallazgos** (0 críticos, 5 altos, 18 medios, 8 bajos, 3 informativos), en las fases 9, 10 y 11.

**Reglas añadidas**

- Si el informe y el código discrepan, gana el código; documéntalo. El código cambió con la Fase 8, así que las líneas citadas pueden no coincidir.
- Si un hallazgo bajo o informativo exige un cambio grande, anótalo en `BACKLOG_AUDITORIA.md` con el motivo.
- Actualiza `CORRECCIONES_ESTADO.md` después de cada hallazgo (sección "Fase N").

## Decisiones de producto

| # | Decisión |
| --- | --- |
| D38 | El token de acceso al panel es **de un solo uso**; la app permite generar un enlace nuevo. Las sesiones caducan a las 12 horas. |
| D39 | El limitador solo cuenta intentos explícitos de autenticación, nunca peticiones de otros sitios, y se reinicia al rotar el token. |
| D40 | El panel controla solo llama.cpp: tampoco **detiene** Ollama. |
| D41 | Se mantiene la cookie y se documenta que los puertos de `127.0.0.1` las comparten. |
| D42 | Ollama se lanza sin las variables `OLLAMA_*` heredadas, salvo `OLLAMA_MODELS` si es una ruta local válida (documentada y visible). |
| D43 | En macOS no se garantiza que el motor muera si SpeedIA es terminada a la fuerza. Se documenta; no se construye un vigilante ahora. |
| D44 | En Linux y macOS la prioridad por defecto es normal cuando no hay permiso para subirla, y la app lo dice. |
| D45 | La `v0.2.0` **publica solo Windows**. Linux y macOS son experimentales y se compilan desde el código fuente. |
| D46 | `release.yml` tiene `dry_run` (activado por defecto en ejecución manual): construye y verifica los tres sistemas sin publicar. |
| D47 | Los archivos grandes se dividen después de publicar la `v0.2.0`. |
