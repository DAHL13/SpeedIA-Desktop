# SpeedIA — Correcciones de auditoría: reglas generales

Lee este archivo al empezar **cualquiera** de las tres fases de corrección. Los informes de origen son `docs/audit/AUDITORIA_pasada_1.md` (H-01 a H-16), `AUDITORIA_pasada_2.md` (H2-01 a H2-12) y `AUDITORIA_pasada_3.md` (H3-01 a H3-15), sobre el commit `5e36408`.

## 1. Qué estás haciendo

Una **etapa de correcciones de seguridad y robustez**, no de funciones nuevas. Son 43 hallazgos repartidos en 3 fases. Cada fase tiene su archivo (`CORRECCIONES_FASE_N_*.md`) con la lista de hallazgos en el orden en que debes atenderlos. El estado de cada uno se lleva en `docs/audit/CORRECCIONES_ESTADO.md`.

## 2. Reglas de trabajo

1. **Una fase por conversación.** Al terminar, detente y entrega el reporte.
2. **Para cada hallazgo, en orden:**
   - **(a)** Verifica en el código que es real. Si no lo es, o está exagerado, explícalo, márcalo como *No reproducible* o *Parcial* y sigue.
   - **(b)** Corrígelo con el cambio mínimo necesario.
   - **(c)** Añade una prueba que **falle antes** del cambio y **pase después**.
3. **Un commit por hallazgo** (o por un grupo muy relacionado), con el ID en el mensaje (`fix(security): H2-01 ...`).
4. **Actualiza `CORRECCIONES_ESTADO.md` después de cada hallazgo**, no solo al final. Es lo que permite continuar en otra conversación.
5. Si el informe y el código discrepan, gana el código; documenta la diferencia.
6. Si una corrección exige una decisión de producto que no está en la sección 3, **pregunta** antes de implementarla.
7. No añadas funcionalidades ni cambies la arquitectura más allá de lo que pide cada hallazgo.
8. No toques hallazgos de otras fases, aunque veas el problema: anótalos en `CORRECCIONES_ESTADO.md` (columna Nota).
9. Mantén las invariantes de `docs/audit/CONTEXTO_AUDITORIA_SpeedIA.md` (sección 7) y las reglas de `docs/plan/00_CONTEXTO.md`.
10. Verifica antes de usar cualquier API, flag o crate; no inventes firmas.

### Si la conversación se alarga

Si notas que te acercas al límite de contexto, **detente en un punto limpio**: termina el hallazgo en curso, haz commit, actualiza `CORRECCIONES_ESTADO.md` y dile al usuario en qué hallazgo quedaste. El usuario abrirá otra conversación con el prompt de continuación.

## 3. Decisiones de producto (valores por defecto)

| # | Tema | Decisión |
| --- | --- | --- |
| D1 | Cerrar la ventana con el motor activo | Se mantiene ocultar a la bandeja. La ventana y la bandeja deben indicar claramente que el motor sigue activo y que el plan de energía está modificado. Al salir de SpeedIA o detener el motor, se restaura todo. |
| D2 | Plan de energía con batería | **No** se cambia automáticamente con batería. Queda como opción desactivada por defecto en ajustes. |
| D3 | Hosts permitidos del motor | **Solo `127.0.0.1`.** Se rechazan `localhost` y `::1`. |
| D4 | Descarga de motores desde la interfaz | El backend es la única fuente de verdad: la IPC recibe solo `(tag, asset_name)` y resuelve el resto contra un catálogo que el backend consulta por su cuenta. |
| D5 | Aceptación de un binario descargado | Siempre explícita y en un paso separado de la descarga, mostrando tag, nombre del asset y SHA-256. Nunca pre-marcada. |
| D6 | Directorio de datos | Si no se puede resolver el directorio del usuario, la app falla con un error claro. Se **elimina** el fallback a `%TEMP%\speedia`. |
| D7 | `powercfg` | Se mantiene, con ruta absoluta (`System32`), timeout y decodificación correcta. Migrar a las APIs nativas de energía queda como mejora futura. |
| D8 | `extra_args` | Se elimina del código de producción. Las pruebas pasan su configuración por variables de entorno de test. |

## 4. Reporte al terminar cada fase

Por cada hallazgo de la fase: **Confirmado / Parcial / No reproducible**, qué se cambió, qué prueba lo cubre y qué quedó pendiente. Además:

1. Resultado de la batería completa: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `cargo build --workspace`, y en `ui/`: `npm run typecheck`, `npm run test`, `npm run build`.
2. Desviaciones del plan y por qué.
3. Cosas que verificaste y resultaron distintas a lo esperado.
4. Hallazgos de otras fases que notaste.
5. Actualiza la sección **"Correcciones de auditoría"** de `docs/plan/PROGRESO.md`, haz commit y detente.
