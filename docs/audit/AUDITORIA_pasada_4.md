# Informe de Auditoría de Software y Seguridad — SpeedIA (Pasada 4: Panel web local)

- **Commit auditado:** `38eea169544e1e1ff179b097a1182e98954a31fc`
- **Documento de referencia:** `docs/audit/CONTEXTO_AUDITORIA_SpeedIA.md` (v2, tras la Etapa 8 y Fase 8 UX)
- **Documentos contrastados:** `docs/WEB_PANEL.md`, `SECURITY.md`, `docs/audit/CORRECCIONES_ESTADO.md`, `docs/audit/BACKLOG_AUDITORIA.md`, `docs/audit/CORRECCIONES_FASE_8_ux.md` y auditorías previas (`AUDITORIA_pasada_1.md` a `_3.md`, `AUDITORIA_verificacion*.md`)
- **Alcance de la pasada 4:**
  - `src-tauri/src/web_panel/` (`mod.rs`, `server.rs`, `security.rs`, `dto.rs`, `assets.rs`) y `src-tauri/build.rs`
  - `src-tauri/tests/web_panel_security.rs`
  - Integración del panel web en `src-tauri/src/lib.rs`, `src-tauri/src/tray.rs`, `crates/speedia-engine/src/telemetry.rs`, `crates/speedia-engine/src/discovery.rs` y `crates/speedia-engine/src/manager.rs`
  - `ui/src/api/` (`index.ts`, `types.ts`, `tauriTransport.ts`, `webTransport.ts`)
  - `ui/src/components/WebPanelView.tsx`, `ui/src/components/WebPanelSettingsPanel.tsx`, integración en `ui/src/App.tsx`, `ui/src/utils/format.ts`, `ui/src/utils/localize.ts`, traducciones `ui/src/i18n/locales/{en,es}.json` y pruebas en `ui/src/components/{Components,Accessibility}.test.tsx`
  - `docs/WEB_PANEL.md` y `SECURITY.md`
- **Fuera de alcance en esta pasada:** Resto de la integración de Ollama, adaptadores y contención Unix (Linux/macOS), `restore.rs`/`safety.rs`, pipeline de release/empaquetado, escáner GGUF y núcleo del planificador/tuner fuera de su invocación desde el panel web (cubiertos por las pasadas 5 y 6).

---

## 1. Resumen ejecutivo

El panel web local de SpeedIA incorpora controles defensivos sólidos en su diseño base: nace desactivado por defecto, se enlaza estrictamente a `127.0.0.1` rechazando cualquier otra dirección, genera secretos de 32 bytes con `getrandom` sin persistirlos en disco ni exponerlos en `Debug`/`Display`, compara secretos en tiempo constante mediante SHA-256 + `subtle::ConstantTimeEq`, valida `Host` antes de enrutar o leer cuerpos, elimina CORS por completo, incrusta los activos estáticos en compilación sin acceso al sistema de archivos ni fallback SPA, aplica `keep_alive(false)` en `hyper` para descartar pipelining/cuerpos no leídos y respeta la lista cerrada de 9 rutas sin exponer ninguna operación de D22.

No obstante, la inspección exhaustiva línea por línea identifica **11 hallazgos** (**0 críticos, 2 altos, 5 medios, 3 bajos y 1 informativo**) con incumplimientos directos de las **invariantes 15, 17 y 26** y salvedades relevantes en las **invariantes 12, 16, 18 y 19**:

| Severidad | Cantidad | Hallazgos |
| --- | :---: | --- |
| **Crítica** | **0** | — |
| **Alta** | **2** | `H4-01`, `H4-02` |
| **Media** | **5** | `H4-03`, `H4-04`, `H4-05`, `H4-06`, `H4-07` |
| **Baja** | **3** | `H4-08`, `H4-09`, `H4-10` |
| **Informativa** | **1** | `H4-11` |
| **Total** | **11** | `H4-01` .. `H4-11` |

Puntos críticos que conviene atender primero:

1. **Bloqueo global explotable desde cualquier página web y autobloqueo tras rotar el token (`H4-01`, Alta):** `AuthRateLimiter` es único para todo el servidor y contabiliza toda petición sin cookie válida (incluidas peticiones cross-site que llegan sin cookie precisamente por `SameSite=Strict`), sin validar `Sec-Fetch-Site` y sin reiniciarse al rotar el token. Una página externa puede bloquear el acceso del usuario legítimo durante 60 s de forma indefinida, y pulsar «Rotar token» con pestañas abiertas dispara reconexiones `EventSource` + `/api/session` que autobloquean al propio usuario.
2. **Fuga de rutas locales en `/api/telemetry` / SSE y bypasses múltiples en `redact_local_paths` (`H4-02`, Alta — incumple Invariante 17):** `GET /api/telemetry` y SSE `telemetry_sample` serializan `EngineStatus::{Failed, Unhealthy}` sin redactar rutas locales; además, `redact_local_paths` filtra rutas sin comillas con espacios, URLs `file://`, UNC con `//`, montajes Unix personalizados, rutas relativas/`~`, rutas escapadas por `format_command_line` (`''` / `'\''`) y rutas entre comillas invertidas.
3. **Incumplimiento de Invariante 15 en `POST /api/engine/stop` (`H4-03`, Media):** `handle_post_engine_stop` omite `validate_json_content_type` y lee el cuerpo sin exigir `Content-Type: application/json`, y `validate_json_content_type` no rechaza cabeceras duplicadas.
4. **Incumplimiento de Invariante 26 (`UX-05`) en `POST /api/engine/stop` + TOCTOU en `start` y contra el autoajuste (`H4-04`, Media):** `POST /api/engine/stop` detiene cualquier motor en ejecución aunque sea distinto del elegido (p. ej. Ollama con preferencia `llama.cpp`, contradiciendo su propio aviso en UI), `POST /api/engine/start` tiene una ventana TOCTOU capaz de matar Ollama recién iniciado o solaparse con `llama-bench`, y `start_autotune` nunca difunde cambios de `tuner_running` por SSE.
5. **Exposición de cookie entre puertos de `127.0.0.1` (`H4-05`, Media), reutilización indefinida del «token de un solo uso» y sesiones sin TTL (`H4-06`, Media), y agotamiento de conexiones / bloqueo indefinido del apagado por `spawn_blocking` no cancelables (`H4-07`, Media).**

---

## 2. Hallazgos detallados

### [H4-01] Bloqueo global por fallos de autenticación explotable desde páginas web externas (DoS cross-site) y autobloqueo tras rotar el token

- **Severidad:** Alta
- **Archivo y línea:**
  - `src-tauri/src/web_panel/server.rs:202-207` (`SessionStore::rotate`), `799-810` (`handle_request`), `911-947` (`handle_token_handshake`), `949-969` (`authenticate_cookie`)
  - `src-tauri/src/web_panel/security.rs:340-390` (`AuthRateLimiter`)
  - `ui/src/components/WebPanelView.tsx:166-172` (`onError` de SSE)
  - `ui/src/api/webTransport.ts:85-120` (`EventSource("/events")`)
- **Qué ocurre y evidencia:**
  El servidor mantiene una única instancia global de `AuthRateLimiter` dentro de `SessionStore` (`server.rs:167-170`), compartida tanto por el handshake de token (`handle_token_handshake`, `server.rs:917-926`) como por toda petición sin cookie válida (`authenticate_cookie`, `server.rs:953-969`):
  ```rust
  // src-tauri/src/web_panel/server.rs:917-925
  if let Some(rem) = store.rate_limiter.lockout_remaining_secs(now) {
      return too_many_requests(rem);
  }
  let valid = extract_query_token(raw_query)
      .is_some_and(|candidate| store.access_token.ct_matches(&candidate));
  if !valid {
      if let Some(rem) = store.rate_limiter.record_failure(now) {
          return too_many_requests(rem);
      }
      ...
  ```
  ```rust
  // src-tauri/src/web_panel/server.rs:953-968
  if let Some(cookie_val) = extract_session_cookie(headers)
      && let Some(session) = store.find_session(&cookie_val)
  {
      return Ok(session);
  }
  if let Some(rem) = store.rate_limiter.lockout_remaining_secs(now) {
      return Err(too_many_requests(rem));
  }
  if let Some(rem) = store.rate_limiter.record_failure(now) {
      return Err(too_many_requests(rem));
  }
  ```
  Esto produce tres fallos combinados:
  1. **No filtra `Sec-Fetch-Site` ni distingue ausencia de cookie frente a credenciales erróneas:** cualquier petición `GET` hacia `http://127.0.0.1:<puerto>/api/status`, `/` o `/?t=x` lleva la cabecera `Host: 127.0.0.1:<puerto>` exacta (pasa `validate_host_header` en `server.rs:790`). Si proviene de una página externa, el navegador omite la cookie precisamente por `SameSite=Strict`, y el servidor la contabiliza como un intento fallido de autenticación en el contador global.
  2. **Bloqueo al usuario legítimo en el handshake:** en `handle_token_handshake` (`server.rs:917`), `lockout_remaining_secs(now)` se comprueba **antes** de verificar `store.access_token`, devolviendo `429 Too Many Requests` durante 60 segundos incluso cuando el usuario introduce el token válido.
  3. **`rotate()` no reinicia `rate_limiter` (`server.rs:202-207`):**
     ```rust
     fn rotate(&mut self) -> Result<SecretToken, String> {
         let next = SecretToken::generate()?;
         self.access_token = next.clone();
         self.sessions.clear();
         Ok(next)
     }
     ```
     Al rotar el token con pestañas abiertas, los SSE se cierran (`generation_tx`), cada pestaña dispara `EventSource` + `transport.getSession()` (`WebPanelView.tsx:167`) con la cookie recién invalidada, acumulando `401` en el mismo limitador sin que `rotate()` lo haya limpiado.
- **Cómo explotarlo o en qué condiciones falla:**
  - **Escenario 1 (DoS desde una página web externa):** Un usuario configura un puerto fijo (p. ej. `49152`, opción explícita en `WebPanelSettingsPanel.tsx:160-175`) o un atacante web descubre el puerto en `127.0.0.1`. Una página maliciosa abierta en el navegador ejecuta cada 60 s:
    ```js
    for (let i = 0; i < 5; i++) {
      fetch(`http://127.0.0.1:49152/?t=x${i}`, { mode: "no-cors" });
      // o bien cinco <img src="http://127.0.0.1:49152/api/status?n=i">
    }
    ```
    Cada petición supera `validate_host_header` (`Host: 127.0.0.1:49152`), carece de cookie por `SameSite=Strict` (o lleva token inválido) y dispara inmediatamente un bloqueo global `429` de 60 s. El usuario legítimo no puede abrir el panel web ni siquiera pegando la URL con el token correcto recién copiado del escritorio (en navegadores sin bloqueo PNA estricto —como Firefox, Safari o desde orígenes HTTP—, el bloqueo es sostenido de forma indefinida).
  - **Escenario 2 (Autobloqueo legítimo al rotar el token o recargar):** El usuario tiene 2–3 pestañas abiertas del panel web y pulsa **Rotar token** en el escritorio. Cada pestaña ejecuta `GET /api/session` (desde `onError`) y reconexión automática de `EventSource` a `GET /events` con la cookie ya invalidada → ≥ 5 fallos en ~1–3 s → bloqueo `429` de 60 s justo antes de que el usuario pegue la nueva URL rotada. Incluso abrir `http://127.0.0.1:<puerto>/` sin sesión y recargar 3 veces genera 6 peticiones (`/` + `/favicon.ico`) que activan el bloqueo `429`.
- **Recomendación concreta:**
  - Rechazar con `403 Forbidden` (sin tocar `AuthRateLimiter`) cualquier petición `GET` hacia `/?t=...`, `/api/*` o `/events` que presente `Sec-Fetch-Site: cross-site` o `same-site` (permitiendo `none` únicamente en navegación de nivel superior `Sec-Fetch-Mode: navigate` para `GET /?t=<token>`, y exigiendo `same-origin` en `/api/*` y `/events`).
  - No contabilizar en `AuthRateLimiter` las peticiones sin cookie y sin parámetro `?t=` (por ejemplo `GET /`, `GET /favicon.ico` o subrecursos sin credenciales); aplicar el limitador únicamente a intentos explícitos de autenticación (parámetro `?t=` presente o cookie `speedia_session` presente pero inválida).
  - Reiniciar `self.rate_limiter` dentro de `SessionStore::rotate()` para que rotar el token desde el escritorio siempre permita al usuario iniciar sesión inmediatamente.
  - En `WebPanelView.tsx:166-172`, cerrar explícitamente el `EventSource` en cuanto `getSession()` devuelva `401`/`429` (y evitar múltiples reintentos automáticos con una cookie revocada).

---

### [H4-02] Fuga de rutas locales del sistema de archivos en `GET /api/telemetry` / SSE `telemetry_sample` y múltiples bypasses en `redact_local_paths`

- **Severidad:** Alta
- **Archivo y línea:**
  - `src-tauri/src/web_panel/server.rs:368-375` (`broadcast_telemetry`), `572` (`collect_redaction_roots`), `835-841` (`GET /api/telemetry`)
  - `src-tauri/src/web_panel/security.rs:405-475` (`UNIX_FS_ROOT_PREFIXES`, `LOCAL_FILE_EXTENSIONS`, `collect_redaction_roots`), `499-755` (`redact_local_paths` y auxiliares)
  - `crates/speedia-engine/src/telemetry.rs:41-55` (`TelemetrySample`)
  - `crates/speedia-engine/src/manager.rs:1203-1269` (`EngineStatus::Failed { reason }`)
- **Qué ocurre y evidencia:**
  La **Invariante 17** establece que no deben aparecer rutas locales en ninguna respuesta del panel. Existen dos brechas concretas:

  **1. Fuga directa sin redacción en `/api/telemetry` y SSE `telemetry_sample`:**
  Mientras `sanitize_status` (`server.rs:316-325`) redacta explícitamente `EngineStatus::Unhealthy { reason }` y `EngineStatus::Failed { reason }` para `GET /api/status` y SSE `engine_status`, tanto `GET /api/telemetry` (`server.rs:835-841`) como `broadcast_telemetry` (`server.rs:368-375`) serializan `TelemetrySnapshot` / `TelemetrySample` en crudo sin sanitizar `engine_status`:
  ```rust
  // src-tauri/src/web_panel/server.rs:835-841
  "/api/telemetry" => {
      if method != Method::GET {
          return method_not_allowed("GET");
      }
      let snap = shared.app_state.telemetry.snapshot();
      json_ok_response(&snap)
  }
  ```
  `TelemetrySample` (`telemetry.rs:43`) incluye `pub engine_status: EngineStatus`, y `TelemetrySnapshot` incluye `latest` más hasta 300 muestras en `history`. Cuando un reinicio automático falla en `manager.rs:1203-1269`, `guard.status` guarda `EngineStatus::Failed { reason: format!("auto-restart failed: {err}") }`, donde `err` puede ser `EngineError::NotFound { engine: bin.display().to_string() }`, `EngineError::NotAccepted { path }` o un error de `spawn_server_process` con la ruta completa del ejecutable local (p. ej. `C:\Users\Alice\AppData\Local\SpeedIA\engines\...\llama-server.exe`). Ese campo se emite íntegro en `/api/telemetry` y `telemetry_sample`.

  **2. Múltiples bypasses deterministas en `redact_local_paths` (`security.rs:499-755`):**
  - **Rutas sin comillas con espacios (Windows y Unix):** `find_unquoted_token_end` (`security.rs:677-691`) corta en el primer espacio `' '`, y `collect_redaction_roots` (`security.rs:462-484`) solo se calcula una vez al arrancar el servidor (`server.rs:572`) **sin incluir** `settings.model_folders`, `custom_binary_path`, `ollama_binary_path` ni carpetas añadidas después. Por tanto:
    - `Loading C:\Program Files\Acme\llama-server.exe` → `Loading [redacted]/Program Files\Acme\llama-server.exe` (filtra `Files\Acme\llama-server.exe`).
    - Incluso bajo `USERPROFILE` (`C:\Users\Alice` conocido): `Failed C:\Users\Alice\My Models\Private Client\m.gguf` → tras `replace_known_roots` queda `[redacted]\My Models\Private Client\m.gguf`, y `find_unquoted_token_end` corta en el espacio tras `My`, devolviendo `[redacted]/My Models\Private Client\m.gguf` (filtra `Models\Private Client\m.gguf`).
    - En Unix/macOS: `loading /Volumes/External Drive/Private/m.gguf` → `loading [redacted]/External Drive/Private/m.gguf`.
  - **URLs `file://`:** `is_local_filesystem_path` (`security.rs:710`) devuelve `false` para cualquier cadena con `"://"`, y `is_root_prev_boundary` (`security.rs:575-583`) no incluye `'/'`. Así, `file:///C:/Users/Alice/secret.gguf` y `file:///home/alice/secret.gguf` se devuelven **100 % sin redactar**.
  - **Rutas UNC con barras diagonales (`//server/share/...`):** `is_windows_unc_path` (`security.rs:702-707`) solo reconoce `\\`, mientras la rama Unix exige `!s.starts_with("//")` (`security.rs:719`). `//fileserver/private/model.gguf` pasa íntegra.
  - **Montajes Unix personalizados, extensiones no listadas, punto final y mayúsculas/minúsculas en macOS:** `UNIX_FS_ROOT_PREFIXES` (`security.rs:405-436`) es sensible a mayúsculas (falla con `/users/alice/...` o `/volumes/...` en APFS/HFS+ insensible a mayúsculas) y solo cubre 30 prefijos; `LOCAL_FILE_EXTENSIONS` (`security.rs:438-458`) omite extensiones reales como `.bak` (generadas por la propia cuarentena de SpeedIA), `.safetensors`, `.mmproj`, `.part`, directorios sin extensión (`/tank/cliente/modelos`) y rutas seguidas de punto final (`/custom/dir/model.gguf.`).
  - **Rutas relativas y prefijo `~`:** `./privado/model.gguf`, `../secret_project/a.gguf`, `~/Models/secret.gguf` y `subcarpeta\privado\a.gguf` no coinciden con ninguna regla y se devuelven íntegras.
  - **Comillas simples escapadas generadas por `format_command_line` (`H2-10`):** en `manager.rs:455` SpeedIA registra en el log el comando formateado con comillas simples literales (`''` en Windows, `'\''` en POSIX). Para `'D:\My Models\Bob''s Model\a.gguf'`, `find_quote_on_same_line` (`security.rs:655-665`) cierra en el primer `'` de `''`, redacta `'D:\My Models\Bob'` y deja la segunda mitad `'s Model\a.gguf'` **sin redactar** (`'[redacted]/Bob''s Model\a.gguf'`).
  - **Comillas invertidas (`` ` ``):** `` ` `` no está en `is_root_prev_boundary`, `is_token_prev_boundary` ni en los delimitadores de comillas (`security.rs:620`), por lo que `` Error in `C:\Users\Alice\secret.gguf` `` se devuelve intacto.
- **Cómo explotarlo o en qué condiciones falla:**
  Reproducible de forma determinista sin condiciones especiales:
  1. Configurar una carpeta de modelos con espacio (p. ej. `D:\Mis Modelos\ClienteX` o `C:\Users\<usuario>\Documents\Mis Modelos\ClienteX`) o un directorio con apóstrofo (`Bob's Models`) y lanzar `llama-server`; consultar `GET /api/logs` o recibir SSE `engine_log` cuando `llama-server` imprima la ruta sin comillas o SpeedIA registre la línea de arranque.
  2. Provocar un fallo de `auto-restart` (p. ej. mover/renombrar el binario con `auto_restart: true`) y consultar `GET /api/telemetry`: `latest.engine_status.reason` y `history[*].engine_status.reason` exponen la ruta completa del binario sin redactar.
- **Recomendación concreta:**
  - Añadir un helper `SharedServerState::sanitize_telemetry_sample(&self, sample: &TelemetrySample) -> TelemetrySample` (y `sanitize_telemetry_snapshot`) que redacte `engine_status` (y cualquier texto libre en `Detected::Unknown { reason }`) tanto en `GET /api/telemetry` como en `broadcast_telemetry`.
  - Incluir dinámicamente en las raíces de redacción las `settings.model_folders` actuales, los directorios de `custom_binary_path`/`ollama_binary_path` y `last_model_path` (actualizándolos o leyéndolos con caché), y evitar registrar la ruta completa del comando sin sanitizar o reconstruir logs de sistema con identificadores opacos.
  - Endurecer `redact_local_paths`: (a) redactar explícitamente esquemas `file://...` antes del chequeo `://`; (b) soportar `//server/share/...`, rutas relativas con separadores (`./`, `../`, `~/`, y tokens con `\` + extensión/subdirectorio) y comparación insensible a mayúsculas en prefijos macOS; (c) manejar escapes `''` y `'\''` en `find_quote_on_same_line` y añadir `` ` `` a los límites de token; (d) para rutas Windows/Unix sin comillas (o `[redacted]\...`), extender el consumo greedy mientras el siguiente segmento contenga separadores de ruta (`\` o `/`) o acabe en una extensión conocida, y recortar puntuación final (`.`, `,`, `:`, `;`) antes de evaluar la extensión.

---

### [H4-03] `POST /api/engine/stop` omite la validación de `Content-Type: application/json` y `validate_json_content_type` no rechaza cabeceras duplicadas

- **Severidad:** Media
- **Archivo y línea:**
  - `src-tauri/src/web_panel/server.rs:1273-1290` (`handle_post_engine_stop`), `1179-1190` (`handle_post_engine_start`)
  - `src-tauri/src/web_panel/security.rs:242-254` (`validate_json_content_type`)
- **Qué ocurre y evidencia:**
  La **Invariante 15** y `SECURITY.md:44` exigen que **todo `POST`** valide `Origin`, `X-SpeedIA-CSRF` y `Content-Type: application/json` **antes** de leer el cuerpo.
  Sin embargo, `handle_post_engine_stop` (`server.rs:1273-1285`) omite por completo `validate_json_content_type` y procede directamente a leer el cuerpo:
  ```rust
  // src-tauri/src/web_panel/server.rs:1273-1285
  async fn handle_post_engine_stop(
      req: Request<Incoming>,
      shared: Arc<SharedServerState>,
  ) -> Response<PanelBody> {
      let body_bytes = match read_bounded_body(req, shared.body_read_timeout).await {
          Ok(b) => b,
          Err(resp) => return resp,
      };
      if !body_bytes.is_empty() && body_bytes.as_ref().trim_ascii() != b"{}" {
          return json_error_response(
              StatusCode::BAD_REQUEST,
              "Unexpected request body for engine stop.",
          );
      }
  ```
  Además, incluso en `handle_post_engine_start`, `validate_json_content_type` (`security.rs:242-254`) solo inspecciona la primera cabecera `Content-Type` (`headers.get(header::CONTENT_TYPE)`), a diferencia de `validate_host_header` y `validate_mutating_headers` que usan `headers.get_all(...)` y rechazan cabeceras duplicadas:
  ```rust
  // src-tauri/src/web_panel/security.rs:242-246
  pub fn validate_json_content_type(headers: &HeaderMap) -> Result<(), &'static str> {
      let Some(val) = headers.get(header::CONTENT_TYPE) else {
          return Err("missing Content-Type header");
      };
  ```
- **Cómo explotarlo o en qué condiciones falla:**
  Enviar una petición `POST /api/engine/stop` con cookie válida, `Origin` y `X-SpeedIA-CSRF`, pero **sin** `Content-Type` o con `Content-Type: text/plain` o `application/x-www-form-urlencoded` (y cuerpo `{}` o vacío): el servidor lee el cuerpo y devuelve `200 OK` deteniendo el motor, incumpliendo la Invariante 15 y `SECURITY.md:44`. Del mismo modo, enviar dos cabeceras `Content-Type: application/json` y `Content-Type: text/plain` a `POST /api/engine/start` supera `validate_json_content_type`. (El riesgo de CSRF directo desde un `<form>` queda mitigado en la práctica por la exigencia previa de `X-SpeedIA-CSRF` y `Origin` en `server.rs:813-818`, pero rompe la defensa en profundidad y la invariante formal.)
- **Recomendación concreta:**
  - Centralizar la validación de `validate_json_content_type(req.headers())` en `handle_request` (o en ambos handlers `POST`, incluido `handle_post_engine_stop`) **antes** de llamar a `read_bounded_body`, devolviendo `415 Unsupported Media Type` si falta o no es `application/json`.
  - Cambiar `validate_json_content_type` en `security.rs:242-254` para iterar con `headers.get_all(header::CONTENT_TYPE)` y rechazar explícitamente cabeceras `Content-Type` duplicadas.
  - Añadir pruebas en `src-tauri/tests/web_panel_security.rs` que verifiquen `415` en `POST /api/engine/stop` sin `Content-Type` o con `text/plain`, y `415` ante cabeceras `Content-Type` duplicadas.

---

### [H4-04] Incumplimiento de la Invariante 26 (`UX-05`) en `POST /api/engine/stop`, ventanas TOCTOU en `POST /api/engine/start` y desincronización SSE de `tuner_running`

- **Severidad:** Media
- **Referencia previa:** `UX-05` (Fase 8 UX), `H-04` (Pasada 1)
- **Archivo y línea:**
  - `src-tauri/src/web_panel/server.rs:1156-1177` (`validate_web_panel_start_engine`), `1231-1248` (`handle_post_engine_start`), `1273-1299` (`handle_post_engine_stop`)
  - `src-tauri/src/lib.rs:1997-2052` (`start_engine_blocking`), `2539-2609` (`launch_with_profile_for_state`), `2888-3085` (`start_autotune`)
  - `crates/speedia-engine/src/manager.rs:403` (`start_locked` llama a `stop_locked()`)
  - `ui/src/components/WebPanelView.tsx:433-439`, `480-484`
- **Qué ocurre y evidencia:**
  Se detectan cuatro defectos de paridad y aislamiento de motores respecto a las **invariantes 18 y 26**:

  1. **`POST /api/engine/stop` detiene cualquier motor sin comprobar `active_engine_kind` ni `engine_kind` (incumple Invariante 26):**
     `handle_post_engine_stop` (`server.rs:1288-1289`) llama directamente a `manager.stop()` sin consultar `settings.active_engine_kind` ni `manager.snapshot().engine_kind`.
     - Si la preferencia es `llama.cpp` pero `Ollama` sigue corriendo (exactamente el «Case B» de `web_panel_security.rs:1058`), `POST /api/engine/stop` **detiene Ollama** (un motor distinto del elegido).
     - Si la preferencia es `Ollama` pero `llama.cpp` está corriendo, `POST /api/engine/stop` **detiene `llama.cpp`** (un motor distinto del elegido).
     - En `WebPanelView.tsx:433-439`, el botón «Detener servidor» aparece habilitado (`disabled={busyAction || !isActive}`) incluso cuando `ollamaRunning` es verdadero, justo encima del aviso (`WebPanelView.tsx:480-484`, `es.json:792`) que indica al usuario: *«Ollama está en marcha actualmente. Detén Ollama desde la aplicación de escritorio de SpeedIA antes de iniciar llama.cpp desde este panel web.»*
  2. **TOCTOU entre `validate_web_panel_start_engine` y `launch_with_profile_for_state` / `manager.start`:**
     En `server.rs:1231-1247`, la guarda `UX-05` se evalúa **una sola vez al inicio** del closure `spawn_blocking`:
     ```rust
     let settings = shared_for_launch.app_state.load_settings_checked();
     if let Err(msg) = validate_web_panel_start_engine(&shared_for_launch.app_state, &settings) {
         return Err(WebStartError::Policy(msg));
     }
     let options = lifecycle_options_from_settings(&settings, &shared_for_launch.app_state.system_guard);
     launch_with_profile_for_state(&shared_for_launch.app_state, &real_profile_id, &model_path, None, options)
     ```
     Antes de llegar a `manager.start()`, `launch_with_profile_for_state` (`lib.rs:2539-2596`) realiza operaciones potencialmente largas (lectura GGUF, sondeo `--help`/`--list-devices`, WMI, caché de benchmarks) sin mantener ningún bloqueo sobre `settings_io_lock` ni `manager.lifecycle_lock`. Después, `start_engine_blocking` (`lib.rs:2010`) **sobrescribe incondicionalmente** `settings.active_engine_kind = EngineKind::LlamaCpp` y `manager.start()` (`manager.rs:403`) ejecuta `let _ = self.stop_locked();`. Si entre la comprobación y el arranque el usuario cambia a Ollama y lo inicia desde el escritorio, la petición web en vuelo **mata Ollama, cambia la preferencia persistida a `llama.cpp` y lanza `llama-server`**.
  3. **TOCTOU entre `POST /api/engine/start` y `start_autotune` (residuo sobre `H-04`):**
     `ensure_tuner_not_running(&state.tuner)?` (`lib.rs:2003`) se ejecuta fuera de `manager.lifecycle_lock`. Si `start_autotune` (`lib.rs:2902-2960`) cambia `tuner.snapshot.state = Running` y ejecuta `manager.stop()` mientras `start_engine_blocking` ya pasó la línea 2003 pero aún no llamó a `manager.start()` (línea 2049), `llama-server` y `llama-bench` pueden ejecutarse simultáneamente (violando Invariantes 11 y 18).
  4. **`start_autotune` nunca difunde cambios de `tuner_running` al panel web por SSE:**
     `WebStatusResponse.tuner_running` (`dto.rs:76`) solo llega por SSE cuando `web_panel.broadcast_engine_status` es invocado (en `status_listener` al cambiar estado del motor y en `set_engine_kind_for_state`, `lib.rs:1258, 3610`). `start_autotune` (`lib.rs:2888-3085`) jamás llama a `broadcast_engine_status` al comenzar ni al terminar/cancelar/fallar (`TunerRunGuard`).
- **Cómo explotarlo o en qué condiciones falla:**
  - **Parada de motor ajeno:** En el escenario exacto de `web_panel_security.rs:1058` (Ollama en marcha, preferencia cambiada a `llama.cpp`), pulsar «Detener» en el panel web o enviar `POST /api/engine/stop` detiene el proceso `ollama` con HTTP `200`, violando la Invariante 26.
  - **Carrera TOCTOU:** Enviar `POST /api/engine/start` desde el panel web mientras el binario aún no está en caché de sondeo y, durante esos ~200–1000 ms, elegir e iniciar Ollama (o iniciar Optimizar) en la ventana de escritorio: el lanzamiento web sobrescribe `engine.json` y detiene Ollama (o arranca en paralelo con `llama-bench`).
  - **UI bloqueada tras autoajuste:** Con el motor en marcha y una pestaña del panel web abierta, iniciar Optimizar en el escritorio: `manager.stop()` difunde `tuner_running: true` (deshabilita «Lanzar»); cuando la optimización termina, no se emite ningún evento SSE y el panel web queda permanentemente en estado `tuner_running: true` con el botón «Lanzar» bloqueado hasta recargar manualmente.
- **Recomendación concreta:**
  - En `handle_post_engine_stop` (`server.rs:1273-1299`), añadir una guarda de servidor simétrica a `validate_web_panel_start_engine` que compruebe bajo una verificación coherente que el motor activo coincide con el motor elegido (y, si D34 limita el control del panel web exclusivamente a `llama.cpp`, rechace con `409 Conflict` detener Ollama), reflejándolo también en `disabled` del botón «Detener» en `WebPanelView.tsx:433-439`.
  - Introducir un lock de coordinación de ciclo de vida en `AppEngineState` (o revalidar atómicamente `active_engine_kind`, motor en marcha y `tuner.is_running()` dentro de `manager.lifecycle_lock` mediante un predicado o cierre antes de `stop_locked()` y antes de escribir `settings.active_engine_kind` en `engine.json`).
  - Invocar `temp_state.web_panel.broadcast_engine_status(&temp_state.manager.snapshot())` al pasar el tuner a `Running` y en todos los puntos de salida de `start_autotune` (incluido `TunerRunGuard::drop`).

---

### [H4-05] Compartición inevitable de la cookie `speedia_session` con otros puertos de `127.0.0.1` (incluido el chat de `llama-server`) y ausencia de validación `Sec-Fetch-Site` en rutas `GET`

- **Severidad:** Media
- **Archivo y línea:**
  - `src-tauri/src/web_panel/security.rs:307-313` (`format_session_set_cookie`), `189-239` (`validate_mutating_headers`)
  - `src-tauri/src/web_panel/server.rs:790-819` (`handle_request`)
  - `ui/src/components/WebPanelView.tsx:443-453` (enlace a `http://127.0.0.1:<llama_port>`)
- **Qué ocurre y evidencia:**
  La cookie de sesión se emite con `speedia_session=<hex>; HttpOnly; SameSite=Strict; Path=/` (`security.rs:307-313`).
  1. **Las cookies en navegadores no están aisladas por puerto (RFC 6265bis):** toda cookie host-only de `127.0.0.1` se envía automáticamente a **cualquier otro puerto de `127.0.0.1`**. El propio `WebPanelView.tsx:443-453` invita al usuario a abrir `http://127.0.0.1:<llama_port>` («Abrir interfaz de chat»), haciendo que el navegador envíe `Cookie: speedia_session=<secreto>` directamente a `llama-server` y a cualquier otro servicio web local que el usuario visite en `127.0.0.1:<otro_puerto>` (servidores de desarrollo, Jupyter, Open WebUI, ComfyUI, etc.).
  2. **Peticiones same-site entre puertos en `GET` sin validar `Sec-Fetch-Site`:** en el modelo de navegadores, `http://127.0.0.1:<otro_puerto>` es **same-site** (mismo sitio, distinto origen) respecto a `http://127.0.0.1:<panel_port>`, por lo que `SameSite=Strict` **sí adjunta la cookie** en peticiones iniciadas desde ese otro puerto. Como `server.rs:812-818` solo valida `Sec-Fetch-Site: same-origin` en métodos distintos de `GET`/`HEAD`, las rutas `GET /api/*` y `GET /events` aceptan peticiones con `Sec-Fetch-Site: same-site` y cookie válida.
- **Cómo explotarlo o en qué condiciones falla:**
  - **Escenario A (captura por otro servicio local en `127.0.0.1`):** El usuario tiene abierto un servidor local cualquiera en `http://127.0.0.1:3000` (o un entorno de desarrollo con terceros/plugins o un proxy de depuración, o `llama-server` con logging de cabeceras). Al cargar cualquier recurso en `127.0.0.1:3000`, ese servidor recibe la cabecera `Cookie: speedia_session=<secreto>`. Desde su propio proceso (sin restricciones CORS del navegador), puede llamar a `GET http://127.0.0.1:<panel_port>/api/session` con esa cookie, leer `csrf_token` y ejecutar `POST /api/engine/start` o `POST /api/engine/stop` (obsérvese que esto ocurre incluso si ese otro servicio corre bajo otro usuario local o dentro de un contenedor/WSL2 con reenvío de puerto a `127.0.0.1`, rompiendo el modelo de confianza de `SECURITY.md:63-66` cuando el usuario usa servicios en contenedores/Docker locales).
  - **Escenario B (disparo de operaciones costosas `GET` desde otro puerto):** Una página servida en `http://127.0.0.1:<otro_puerto>` incluye etiquetas `<img src="http://127.0.0.1:<panel_port>/api/models?1">` … `?8`: el navegador adjunta `Cookie: speedia_session=...` (same-site) y `Sec-Fetch-Site: same-site`; el servidor ejecuta 8 escaneos completos de disco/GGUF simultáneos (véase también `H4-07`).
- **Recomendación concreta:**
  - Exigir `Sec-Fetch-Site: same-origin` (cuando la cabecera esté presente) también en todas las rutas `GET /api/*` y `GET /events`, rechazando `same-site` y `cross-site` con `403 Forbidden` antes de `authenticate_cookie`.
  - Documentar explícitamente en `SECURITY.md` la limitación inherente a las cookies en `127.0.0.1` compartidas entre puertos (p. ej. con servicios en Docker/WSL2 o servidores de desarrollo locales).
  - Para eliminar por completo la exposición de la credencial a otros puertos en `127.0.0.1`, considerar a medio plazo mantener el token de sesión en `sessionStorage` de la pestaña (aislado estrictamente por **origen = esquema + host + puerto**) enviado por cabecera `Authorization: Bearer` (reemplazando `EventSource` nativo por `fetch("/events", { headers: { Authorization: ... } })` + `ReadableStream`), o al menos acotar `Path=/api` y usar `speedia_session_<puerto>` para evitar colisiones entre instancias.

---

### [H4-06] El «token de un solo uso» (`/?t=<token>`) es reutilizable indefinidamente, las sesiones nunca caducan y las sesiones expulsadas por FIFO conservan sus flujos SSE abiertos

- **Severidad:** Media
- **Archivo y línea:**
  - `src-tauri/src/web_panel/server.rs:86-90` (`WebSession`), `190-200` (`SessionStore::issue_session`), `799` (comentario), `911-947` (`handle_token_handshake`), `1306-1385` (`handle_sse_events`)
  - `src-tauri/src/web_panel/security.rs:307-313` (`format_session_set_cookie`)
  - `docs/WEB_PANEL.md:17` y `ui/src/i18n/locales/en.json:777`
- **Qué ocurre y evidencia:**
  1. **Token reutilizable pese a presentarse como de un solo uso:** `docs/WEB_PANEL.md:17` (*«One-time access URL»*), `en.json:777` (*«One-time access URL (contains session token)»*) y `server.rs:799` (*«One-time token handshake»*) describen la URL `GET /?t=<token>` como de un solo uso. Sin embargo, `handle_token_handshake` (`server.rs:911-947`) solo valida `store.access_token.ct_matches(&candidate)` y emite una nueva sesión con `store.issue_session()`, sin consumir, invalidar ni caducar `store.access_token`.
  2. **Sesiones sin expiración:** `WebSession` (`server.rs:86-90`) contiene únicamente `id: SecretToken` y `csrf_token: SecretToken`, sin marca temporal (`created_at` / `last_seen`) ni TTL; la cookie tampoco lleva `Max-Age` ni `Expires`. Mientras el panel siga activo, una sesión creada días atrás permanece válida indefinidamente.
  3. **Sesiones expulsadas retienen sus flujos SSE abiertos:** al crearse la sesión n.º 17, `issue_session()` (`server.rs:195-197`) expulsa la sesión más antigua mediante `self.sessions.pop_front()` sin incrementar `generation_tx` ni asociar un canal de cancelación por sesión. `handle_sse_events` (`server.rs:1306-1385`) solo autentica la cookie al abrir `/events` y únicamente se cierra cuando cambia `generation_tx` (rotación manual o apagado). Por tanto, una sesión ya expulsada de `SessionStore.sessions` sigue recibiendo indefinidamente eventos `engine_status`, `telemetry_sample`, `engine_log` y `profile_changed`.
- **Cómo explotarlo o en qué condiciones falla:**
  - Un usuario copia la «One-time access URL» al portapapeles (o queda en el historial del portapapeles de Windows `Win+V` o en un navegador secundario); asume que, tras usarla una vez, el enlace ya no sirve. Horas o días después, el enlace sigue generando nuevas sesiones válidas sin aviso.
  - Abrir 17 handshakes sucesivos expulsa la sesión 1 de `SessionStore` (sus llamadas HTTP devuelven `401`), pero su flujo `GET /events` abierto continúa transmitiendo telemetría y logs indefinidamente y manteniendo `web_clients > 0`.
- **Recomendación concreta:**
  - Decidir explícitamente el contrato de seguridad y alinear código y documentación:
    - **Opción recomendada (un solo uso real o TTL corto):** consumir/rotar el token de bootstrap tras el primer intercambio exitoso (regenerando en el escritorio un nuevo enlace «Generar nuevo enlace de acceso» bajo demanda) o, si se desea reutilización deliberada para abrir varias pestañas, eliminar la etiqueta «One-time / de un solo uso» de `docs/WEB_PANEL.md`, la UI y los comentarios, documentando claramente que es un *token de acceso reutilizable hasta rotación*.
  - Añadir a `WebSession` marcas temporales (`created_at`, `last_seen`) con TTL absoluto y de inactividad (p. ej. 8 h / 2 h) y purgar sesiones vencidas en cada consulta.
  - Asociar a cada `WebSession` un `watch::Sender<bool>` (o comprobar la vigencia del `session_id` periódicamente en el bucle SSE) de modo que al expulsar o expirar una sesión se cierre inmediatamente su flujo SSE asociado.

---

### [H4-07] Bloqueo indefinido del apagado por tareas `spawn_blocking` no cancelables, agotamiento de las 8 conexiones/4 SSE y riesgo de deadlock en `WebPanelController::start_with_config`

- **Severidad:** Media
- **Archivo y línea:**
  - `src-tauri/src/web_panel/server.rs:479-534` (`TimedTcpStream`), `638-722` (`RunningWebPanel::start`, `stop_inner`, `Drop`), `989-1000` (`handle_get_models`), `1044-1065` (`handle_get_profiles`), `1230-1248` (`handle_post_engine_start`), `1306-1385` (`handle_sse_events`)
  - `src-tauri/src/web_panel/mod.rs:66-102` (`start_with_config`)
  - `src-tauri/src/lib.rs:3385-3411` (`configure_web_panel_for_state`), `3796-3806` (`RunEvent::Exit`)
  - `ui/src/App.tsx:746-755` (`handleConfigureWebPanel`)
- **Qué ocurre y evidencia:**
  1. **Tareas `spawn_blocking` no cancelables bloquean el apagado del panel y la salida de SpeedIA:**
     En `handle_get_models` (`server.rs:990-995`):
     ```rust
     let scan_res = tokio::task::spawn_blocking(move || {
         let cancel = AtomicBool::new(false);
         scan_models_for_state(&shared_for_blocking.app_state, &cancel)
     })
     .await;
     ```
     A diferencia de los comandos de escritorio (`scan_models`/`list_models`, `lib.rs:3348-3358`) que usan `begin_new_model_scan_token` para cancelar escaneos previos, el panel web crea un `AtomicBool::new(false)` local imposible de cancelar. Cuando el usuario desactiva el panel o cierra la aplicación (`RunningWebPanel::stop_inner`, `server.rs:705-712` → `handle.join()`), al finalizar `rt.block_on(...)` cae el `tokio::runtime::Runtime` (`server.rs:691`). En Tokio, `Runtime::drop` espera **sin límite de tiempo** a que terminen todas las tareas `spawn_blocking` activas (escaneos de hasta 500 archivos GGUF, `build_profile_catalog_for_state` con sondeos de hasta 15 s + WMI de 3 s, o `launch_with_profile_for_state`). Además, 8 peticiones `GET /api/models` simultáneas ejecutan 8 escaneos completos en paralelo que siguen corriendo incluso si el cliente cierra el socket.
  2. **Agotamiento sencillo de las 8 conexiones y 4 plazas SSE:**
     - El semáforo de 8 conexiones (`server.rs:638`) se adquiere antes de validar `Host`/cookie y se retiene hasta `header_read_timeout` (5 s) por cada socket local que envíe cabeceras incompletas (demostrado incluso en `web_panel_security.rs:610-635`). 8 conexiones TCP en bucle impiden permanentemente el acceso legítimo (`503`), y cada conexión extra por encima de 8 genera un `tokio::spawn` sin cota de concurrencia (`server.rs:640-650`).
     - En `TimedTcpStream::poll_write` (`server.rs:514-529`), cualquier escritura exitosa de ≥ 1 byte reinicia `self.write_sleep = None`. Un cliente SSE que lea 1 byte cada 4 s (o simplemente deje de leer mientras se llena el búfer TCP de loopback de 128–512 KiB a ~1 KiB cada 1.5 s, tardando varios minutos) retiene indefinidamente tanto una plaza SSE (de 4) como una conexión (de 8). Además, en `handle_sse_events` (`server.rs:1360, 1370`), cuando la cola `mpsc(32)` se llena (`TrySendError::Full`), los eventos se descartan silenciosamente sin cerrar al cliente rezagado.
  3. **Riesgo de deadlock AB-BA y estado desincronizado en `WebPanelController::start_with_config` (`mod.rs:66-102`):**
     `start_with_config` suelta `self.inner` para llamar a `old.stop()` y `RunningWebPanel::start(...)`, sin un lock separado que serialice operaciones de ciclo de vida (`start`/`stop`/`shutdown`):
     ```rust
     // src-tauri/src/web_panel/mod.rs:83-90
     match RunningWebPanel::start(app_state, config) {
         Ok(server) => {
             let mut guard = self.lock_inner();
             ...
             guard.running = Some(server); // <-- si otro hilo ya insertó `Some(server_a)`, su Drop hace join() DENTRO de `self.inner`!
     ```
     Si dos llamadas concurrentes a `configure_web_panel` se solapan, asignar `guard.running = Some(server_b)` ejecuta `Drop` de `server_a` (`handle.join()`) **mientras se retiene el mutex `self.inner`**. Si el hilo de `server_a` invoca `broadcast_profile_changed` o `broadcast_engine_status` (que adquieren `self.inner`, `mod.rs:146, 179`), se produce un **deadlock AB-BA**. Asimismo, si el usuario intenta cambiar a un puerto ocupado mientras el panel está activo, `start_with_config` detiene primero el servidor vigente (`mod.rs:78`), falla al enlazar el nuevo puerto y devuelve `Err`; `App.tsx:746-755` no llama a `setWebPanelStatus`, dejando la UI mostrando el puerto anterior como «Activo» cuando el servidor ya se ha detenido, y `engine.json` conserva la configuración antigua.
- **Cómo explotarlo o en qué condiciones falla:**
  - Iniciar `GET /api/models` sobre una carpeta grande en disco lento (o 8 peticiones en paralelo) y cerrar SpeedIA o desactivar el panel: el cierre se congela esperando a que todos los escaneos terminen.
  - Un proceso local abre 8 sockets a `127.0.0.1:<puerto>`, envía `GET / HTTP/1.1\r\n` y reconecta al cumplirse 5 s: toda petición legítima recibe `503 Service Unavailable`.
  - En `WebPanelSettingsPanel`, escribir un puerto ya ocupado por otro servicio (p. ej. el puerto de `llama-server`) y pulsar «Aplicar puerto»: el panel en marcha se cae, pero el indicador sigue mostrando «Activo» hasta pulsar «Actualizar».
- **Recomendación concreta:**
  - Compartir un `Arc<AtomicBool>` de cancelación (asociado al apagado del servidor y reutilizando `begin_new_model_scan_token` o un *single-flight* para `GET /api/models`) que se active en `stop_inner()`, y usar `rt.shutdown_timeout(Duration::from_millis(500))` al cerrar el runtime del panel web para garantizar que `shutdown()` nunca cuelgue el cierre de la aplicación.
  - En `WebPanelController`, añadir un `lifecycle_lock: Mutex<()>` separado (como `EngineManager.lifecycle_lock` en `H-04`) para serializar `start_with_config`, `stop` y `shutdown`, y extraer cualquier instancia previa de `guard.running` antes de soltarla fuera del lock `self.inner`.
  - En `App.tsx:746-755`, refrescar `loadWebPanelStatus()` también en el bloque `catch` / `finally` de `handleConfigureWebPanel` (o intentar enlazar el nuevo socket antes de parar el servidor anterior cuando cambie el puerto).
  - En `handle_sse_events`, cerrar la conexión SSE cuando `tx.try_send(...)` devuelva `TrySendError::Full` repetidamente (p. ej. tras N descartes consecutivos) para liberar plazas ocupadas por clientes estancados, y limitar la concurrencia de respuestas `503` (o escribirlas con un `Semaphore` / timeout muy breve).

---

### [H4-08] `OpaqueIdRegistry` nunca purga entradas ni revalida pertenencia a `model_folders` al iniciar el motor (ni rota sus IDs al rotar el token)

- **Severidad:** Baja
- **Archivo y línea:**
  - `src-tauri/src/web_panel/server.rs:92-149` (`OpaqueIdRegistry`), `242-256` (`rotate_token`), `297-306` (`sanitize_status`), `1213-1248` (`handle_post_engine_start`)
  - `docs/WEB_PANEL.md:3, 29`
- **Qué ocurre y evidencia:**
  `OpaqueIdRegistry` (`server.rs:92-149`) solo inserta pares `(opaque_id <-> path/real_id)` y nunca los elimina, expira ni rota:
  1. **Sin revalidación contra `settings.model_folders`:** `handle_post_engine_start` (`server.rs:1213-1247`) resuelve `model_path` desde `OpaqueIdRegistry` y pasa directamente esa ruta a `launch_with_profile_for_state` sin comprobar que el archivo siga estando dentro de una carpeta configurada actualmente en `settings.model_folders`. Si el usuario elimina una carpeta de modelos en el escritorio (`remove_model_folder`), cualquier `model_id` previamente registrado sigue siendo lanzable desde el panel web.
  2. **Registro implícito de archivos no indexados desde `sanitize_status`:** en `server.rs:297-306`, cuando el usuario abre en el escritorio un archivo `.gguf` puntual fuera de sus carpetas indexadas (`pick_model_file`) y lo inicia, cualquier consulta a `GET /api/status` (o difusión SSE) registra ese archivo en `OpaqueIdRegistry` y expone su `active_model_id`, permitiendo que el panel web lo relance más adelante pese a que `docs/WEB_PANEL.md:3, 29` limita el panel a *«already-indexed models»*.
  3. **Sin rotación ni poda:** `SharedServerState::rotate_token` (`server.rs:242-256`) no regenera `opaque_ids.secret` ni limpia el mapa, manteniendo estables los IDs de sesiones anteriores y permitiendo crecimiento indefinido del mapa si se añaden/eliminan muchos modelos o perfiles personalizados en una sesión prolongada.
- **Cómo explotarlo o en qué condiciones falla:**
  El usuario añade temporalmente una carpeta `D:\Privado`, abre el panel web (`GET /api/models` obtiene `m_<hex>`), y luego elimina `D:\Privado` desde el escritorio. El panel web puede seguir invocando `POST /api/engine/start` con ese `m_<hex>` y cargar el modelo de la carpeta ya retirada (incluso tras pulsar «Rotar token» si se conserva el ID en un cliente autorizado).
- **Recomendación concreta:**
  - Al ejecutar `POST /api/engine/start`, verificar que `model_path` (resuelto canónicamente y rechazando symlinks) siga residiendo dentro de alguna de las carpetas actuales de `settings.model_folders` y que el perfil exista en `ProfileStore` (o sea built-in).
  - En `sanitize_status`, asignar `active_model_id` solo consultando (`lookup`) sin insertar modelos que no estén indexados en `model_folders`.
  - Regenerar `OpaqueIdRegistry` (nuevo `secret` y tablas vacías) dentro de `rotate_token()`, y reemplazar/podar las entradas obsoletas al completar `GET /api/models` y `GET /api/profiles`.

---

### [H4-09] Lecturas síncronas de `engine.json`/`profiles.json` sin lock de IO y redacción de hasta ~12.8 MiB de logs en hilos del runtime Tokio

- **Severidad:** Baja
- **Referencia previa:** `V-03` (Fase 4), `H3-09` (Pasada 3)
- **Archivo y línea:**
  - `src-tauri/src/web_panel/server.rs:307-311`, `338` (`sanitize_status`), `854-867` (`GET /api/logs`), `973-977` (`handle_get_session`)
  - `src-tauri/src/lib.rs:220-285` (`load_settings_checked`, `load_profiles_checked`)
  - `crates/speedia-engine/src/logs.rs:24` (`MAX_LOG_LINE_BYTES = 64 * 1024`)
- **Qué ocurre y evidencia:**
  1. `sanitize_status` (`server.rs:307-311, 338`) y `handle_get_session` (`server.rs:973-977`) invocan `load_profiles_checked()` y `load_settings_checked()` **directamente en el hilo async de Tokio** (runtime configurado con `worker_threads(2)`, `server.rs:599`) y **sin adquirir `profiles_io_lock` ni `settings_io_lock`**. Cada llamada lee archivos de disco y, ante un error de lectura, invoca `load_settings_or_quarantine` / `ProfileStore::load_or_quarantine`. En Windows, una colisión transitoria con un `save_settings_checked` / `save_profiles_checked` concurrente desde el escritorio puede interpretar un `SHARING_VIOLATION` como archivo corrupto y mover un `engine.json` o `profiles.json` válido a `.corrupt.*.bak` (el mismo riesgo que `V-03` cerró para `bench_cache.json`).
  2. `GET /api/logs` (`server.rs:854-867`) lee hasta `MAX_WEB_LOG_LINES = 200` líneas de hasta `MAX_LOG_LINE_BYTES = 64 KiB` (hasta **12.8 MiB** de texto bruto antes de escapar JSON), ejecuta `redact_local_paths` (que itera todas las raíces conocidas carácter por carácter sobre cada línea) y serializa el vector JSON completo de forma síncrona sobre un worker thread de Tokio, sin `spawn_blocking` ni cota total de bytes de respuesta.
- **Cómo explotarlo o en qué condiciones falla:**
  - Si `llama-server` emite 200 líneas largas (p. ej. volcados verbosos o errores repetidos de hasta 64 KiB) y un cliente consulta `GET /api/logs`, se genera una respuesta > 12 MiB que bloquea uno de los 2 hilos del runtime del panel web durante la redacción y serialización.
  - Consultar `GET /api/status` en bucle mientras el escritorio guarda preferencias/perfiles en Windows expone la ventana de carrera sin `settings_io_lock`/`profiles_io_lock`.
- **Recomendación concreta:**
  - Adquirir `settings_io_lock` y `profiles_io_lock` al leer `engine.json`/`profiles.json` (o mantener en `AppEngineState` una copia en memoria actualizada al guardar para lecturas rápidas sin I/O de disco en rutas calientes como `sanitize_status` y `broadcast_engine_status`).
  - Mover `GET /api/logs` a `spawn_blocking` y añadir un tope total de bytes serializados (p. ej. 256 KiB–512 KiB truncando líneas antiguas o recortando cada línea a p. ej. 4 KiB en la vista web).

---

### [H4-10] Defectos menores de protocolo HTTP, cabeceras de respuesta y comportamiento de UI en el panel web

- **Severidad:** Baja
- **Archivo y línea:**
  - `src-tauri/src/web_panel/server.rs:643-646` (respuesta `503` cruda), `757-767` (`method_not_allowed`), `799-804` (`GET /?query`), `1136-1142` (`read_bounded_body`)
  - `src-tauri/src/web_panel/security.rs:180` (`validate_host_header` con puerto `80`)
  - `src-tauri/src/lib.rs:2376`, `2412`, `2526`, `3027` (cambios de perfil sin `broadcast_profile_changed`)
  - `ui/src/App.tsx:1401-1439` (`web_unauthenticated`)
  - `ui/src/components/WebPanelView.tsx:157-172` (deduplicación de logs, estado `429` y error SSE `503`)
- **Qué ocurre y evidencia:**
  1. **Respuesta `503` sin cabeceras de seguridad:** al alcanzarse las 8 conexiones (`server.rs:643-646`), el servidor escribe una respuesta HTTP cruda que solo incluye `Cache-Control: no-store`, omitiendo `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`, `Referrer-Policy: no-referrer` y `Content-Security-Policy` (contradiciendo `SECURITY.md:47`).
  2. **`405 Method Not Allowed` sin `Content-Type`:** `method_not_allowed` (`server.rs:757-767`) envía un cuerpo JSON `{"error":"Method not allowed"}` sin cabecera `Content-Type: application/json; charset=utf-8`.
  3. **Error de lectura chunked/IO reportado como `413`:** en `read_bounded_body` (`server.rs:1136-1142`), cualquier error de `limited.collect()` (incluso codificación `Transfer-Encoding: chunked` malformada o cierre prematuro) se devuelve como `413 Payload Too Large` en lugar de distinguir `LengthLimitError` (`413`) frente a `400 Bad Request`.
  4. **`GET /?param=valor` rechaza usuarios ya autenticados y cuenta como fallo de auth:** `server.rs:799` enruta cualquier `raw_path == "/" && raw_query.is_some()` a `handle_token_handshake`, incluso si no existe el parámetro `t` y la petición trae una cookie de sesión válida, devolviendo `401` e incrementando `AuthRateLimiter`. Adicionalmente, si se configurara el puerto fijo `80`, los navegadores omiten `:80` en `Host` y `Origin`, fallando contra la comparación literal `127.0.0.1:80`.
  5. **Vista `web_unauthenticated` prácticamente inalcanzable:** `App.tsx:1401-1439` y `ui/src/api/index.ts:61-63` implementan una pantalla amigable cuando `/api/session` devuelve `401`/`429`, pero `GET /` (`index.html`) está detrás de `authenticate_cookie` (`server.rs:807`), por lo que el navegador recibe JSON crudo `401` y nunca carga el bundle React.
  6. **Desincronización de perfiles y fallo silencioso al superar 4 clientes SSE:** `save_custom_profile` (`lib.rs:2376`), `delete_custom_profile` (`lib.rs:2412`), `import_profile_json` (`lib.rs:2526`) y el cierre de `start_autotune` (`lib.rs:3027`) emiten `"profiles://active-changed"` al escritorio pero no llaman a `web_panel.broadcast_profile_changed`. Además, al abrir una 5.ª pestaña (`GET /events` devuelve `503`), `WebPanelView` no muestra ningún aviso de que el flujo en vivo no está conectado, y `onLog` (`WebPanelView.tsx:157-161`) no deduplica por `entry.seq` respecto al `getLogs()` inicial.
- **Cómo explotarlo o en qué condiciones falla:**
  - Abrir `http://127.0.0.1:<puerto>/` sin sesión muestra JSON en crudo en vez de la pantalla `web_unauthenticated`; navegar a `http://127.0.0.1:<puerto>/?ref=test` con sesión válida devuelve `401` y suma al limitador de fallos; abrir una 5.ª pestaña deja la telemetría y los logs congelados sin aviso al usuario.
- **Recomendación concreta:**
  - Incluir las 5 cabeceras de seguridad en el literal `503` (`server.rs:643-646`) y `Content-Type: application/json; charset=utf-8` en `method_not_allowed` (`server.rs:757-767`).
  - En `read_bounded_body`, inspeccionar `err.is::<http_body_util::LengthLimitError>()` para devolver `413` solo por tamaño y `400` ante chunked/framing malformado.
  - Entrar a `handle_token_handshake` solo cuando `raw_query` contenga el parámetro `t=` (o redirigir a `/` si ya existe cookie válida sin `t=`), y en `validate_host_header`/`validate_mutating_headers` contemplar `127.0.0.1` sin `:80` cuando `port == 80` (o prohibir puertos privilegiados `< 1024` si no se desea soportar `:80`).
  - Llamar a `web_panel.broadcast_profile_changed` también desde `save_custom_profile`, `delete_custom_profile`, `import_profile_json` y el cierre de `start_autotune` (y refrescar `getProfiles()` en `WebPanelView` cuando llegue un `active_profile_id` no presente en la lista local); deduplicar logs por `seq` y avisar si SSE falla con `503`.

---

### [H4-11] Divergencias documentales en `SECURITY.md` y `docs/WEB_PANEL.md` frente al código actual

- **Severidad:** Informativa
- **Archivo y línea:**
  - `SECURITY.md:8-12`, `30`, `44`, `47`, `54`
  - `docs/WEB_PANEL.md:3`, `17`, `29-30`, `37`, `58`
  - `src-tauri/src/web_panel/server.rs:643-646`, `941`, `1273-1289`
- **Qué ocurre y evidencia:**
  Se observaron varias afirmaciones documentales que no coinciden exactamente con el comportamiento implementado en el commit `38eea16`:
  1. `SECURITY.md:30` afirma que `GET /?t=<token>` devuelve **`303 See Other`**, pero `server.rs:941` devuelve **`302 Found`** (`StatusCode::FOUND`, probado como `302` en `web_panel_security.rs:99`).
  2. `docs/WEB_PANEL.md:17` y la UI (`en.json:777`) denominan a la URL «One-time access URL», pero el token no es de un solo uso (`H4-06`).
  3. `SECURITY.md:44` afirma que todo `POST` exige `Content-Type: application/json`, pero `POST /api/engine/stop` no lo exige (`H4-03`).
  4. `SECURITY.md:47` afirma que toda respuesta lleva las 5 cabeceras de seguridad, pero el `503` por límite de conexiones solo lleva `Cache-Control: no-store` (`H4-10`).
  5. `SECURITY.md:54` afirma que se eliminan todas las rutas locales en las respuestas del panel, pero `/api/telemetry` y SSE `telemetry_sample` no pasan por `redact_local_paths` (`H4-02`).
  6. `SECURITY.md:8-12` y `docs/WEB_PANEL.md:37` mantienen redacción anterior a la Etapa 8 («Managed `llama-server` instances», «Changing Windows safety settings», «Temporary Windows adjustments») sin reflejar Ollama ni Linux/macOS.
- **Cómo explotarlo o en qué condiciones falla:**
  Genera falsas expectativas de seguridad en usuarios y revisores (p. ej. creer que la URL copiada caducó tras abrirse una vez, o que todas las respuestas HTTP cumplen el perfil de cabeceras y redacción descrito).
- **Recomendación concreta:**
  - Corregir el código en `H4-02`, `H4-03`, `H4-04`, `H4-06` y `H4-10` (incluyendo cambiar `StatusCode::FOUND` a `StatusCode::SEE_OTHER` si se prefiere `303`, o actualizar `SECURITY.md:30` a `302 Found`) y sincronizar `SECURITY.md` y `docs/WEB_PANEL.md` con el estado real tras la Etapa 8.

---

## 3. Evaluación invariante por invariante

Evaluación de las invariantes aplicables de la sección 7 de `docs/audit/CONTEXTO_AUDITORIA_SpeedIA.md` dentro del alcance de la Pasada 4 (commit `38eea169544e1e1ff179b097a1182e98954a31fc`):

| # | Invariante | Estado | Referencia / Hallazgos |
| :-: | --- | --- | --- |
| **4** | Solo local (`127.0.0.1`) | **Cumple** | `security.rs:16, 160-167`, `server.rs:552-557`, `mod.rs:105-115` |
| **5** | Sin telemetría ni red no declarada | **Cumple** | `server.rs`, `ui/src/api/{index,webTransport}.ts`, `security.rs:64`, `format.ts:67-91` |
| **12** | Muestreo acotado (cero sondeo en reposo) | **Cumple parcialmente / Con salvedades** | `telemetry.rs:84-86, 188-206, 363-370`, `server.rs:412-422, 1320-1324`; ver `H4-06`, `H4-07` |
| **13** | Panel web desactivado por defecto y solo `127.0.0.1` | **Cumple** | `discovery.rs:160-161`, `mod.rs:42-49`, `lib.rs:3689-3695`, `security.rs:160-167` |
| **14** | Lista cerrada de 9 rutas; ninguna operación D22 | **Cumple** | `server.rs:820-909`, `assets.rs:12-45`, `build.rs:64-97`, `WebPanelView.tsx`; nota menor en `H4-08`, `H4-10` |
| **15** | `Host` en toda petición; `Origin`, `X-SpeedIA-CSRF` y `Content-Type` en todo `POST` antes de leer el cuerpo | **Incumple** | `server.rs:790, 813-818, 1183, 1273-1285`, `security.rs:170-254`; ver `H4-03` |
| **16** | Token 32 B CSPRNG en memoria, tiempo constante, nunca en logs/disco; rotar/desactivar invalida sesiones | **Cumple parcialmente / Con salvedades** | `security.rs:72-130`, `dto.rs:30-47`, `lib.rs:3402-3408`, `server.rs:202-207, 242-256`; ver `H4-01`, `H4-05`, `H4-06` |
| **17** | Sin rutas locales en ninguna respuesta del panel | **Incumple** | `server.rs:368-375, 572, 835-841`, `security.rs:405-755`, `manager.rs:1203-1269`; ver `H4-02` |
| **18** | Paridad con el escritorio (`SystemGuard`, validaciones, bloqueos) | **Cumple parcialmente / Con salvedades** | `server.rs:1231-1247`, `lib.rs:1997-2052, 2539-2609, 2888-3085`; ver `H4-04`, `H4-08` |
| **19** | Límites del panel (8 conn, 4 SSE, 16 ses., 8 KiB cab., 16 KiB cuerpo, timeouts, bloqueo) | **Cumple parcialmente / Con salvedades** | `security.rs:25-60, 340-390`, `server.rs:638-675, 1109-1145, 1306-1385`; ver `H4-01`, `H4-06`, `H4-07`, `H4-09` |
| **26** | Panel web no lanza ni detiene un motor distinto del elegido; enlace de chat solo con `llama.cpp` en marcha | **Incumple** | `server.rs:1156-1177, 1231-1247, 1273-1299`, `WebPanelView.tsx:188-195, 433-453`; ver `H4-04` |

### Justificación detallada por invariante

- **Invariante 4 (Cumple — alcance panel web):** `validate_bind_host` (`security.rs:160-167`) solo acepta `"127.0.0.1"` devolviendo `Ipv4Addr::LOCALHOST`; `RunningWebPanel::start` (`server.rs:552-557`) enlaza exclusivamente esa IPv4; y el lanzamiento del motor desde el panel (`launch_with_profile_for_state` → `start_engine_blocking`, `lib.rs:2004`) valida `config.validate()` con `host == "127.0.0.1"`.
- **Invariante 5 (Cumple — alcance panel web y `ui/src/api/`):** `server.rs` no realiza conexiones salientes; `ui/src/api/index.ts:40` y `webTransport.ts:42, 85` solo consultan rutas relativas del mismo origen (`/api/*`, `/events`); `WEB_PANEL_CSP` (`security.rs:64`) restringe `default-src 'none'; connect-src 'self'`; el enlace de chat en `WebPanelView.tsx:188-195, 443-453` pasa por `isSafeLoopbackEndpoint` (`ui/src/utils/format.ts:67-91`).
- **Invariante 12 (Cumple parcialmente / Con salvedades):** `TelemetrySampler` (`telemetry.rs:84-86, 363-370`) duerme indefinidamente en un `Condvar` con cero sondeo cuando `!panel_visible && !engine_active && web_clients == 0`, y `SseClientGuard::drop` (`server.rs:416-421`) restaura `web_clients` al desconectarse el cliente o cerrarse/rotarse el panel. *Salvedades:* colapsar la tarjeta de telemetría o pasar la pestaña a segundo plano en `WebPanelView.tsx:549-555` no cierra `/events` (coherente con `docs/WEB_PANEL.md:45`, pero mantiene el muestreo activo mientras la pestaña exista); además, clientes SSE estancados (`H4-07`) o sesiones expulsadas por FIFO (`H4-06`) retienen `SseClientGuard` vivo y mantienen el muestreo activo.
- **Invariante 13 (Cumple):** `EngineSettings::default()` (`discovery.rs:160-161`) fija `web_panel_enabled: false` y `web_panel_port: None`; `WebPanelController::new()` (`mod.rs:42-49`) nace detenido; `lib.rs:3689-3695` solo arranca al inicio si el usuario lo habilitó explícitamente; y `validate_bind_host` (`security.rs:160-167`) rechaza `0.0.0.0`, `localhost`, `::1`, `127.0.0.2`, etc. antes de `TcpListener::bind` (verificado en `web_panel_security.rs:124-188`).
- **Invariante 14 (Cumple):** El enrutador de `server.rs:820-909` admite exactamente las 9 rutas (`/api/session`, `/api/status`, `/api/telemetry`, `/api/models`, `/api/profiles`, `/api/logs`, `/events` en `GET`; `/api/engine/start`, `/api/engine/stop` en `POST`), más `GET /?t=<token>` y activos estáticos incrustados en tiempo de compilación (`assets.rs:12-45`, `build.rs:64-97`, solo `GET`/`HEAD`, sin lectura de disco ni fallback SPA). Ninguna operación de D22 existe en el servidor ni en `WebPanelView.tsx`. Variantes con `//`, barras finales, mayúsculas, `%2e`/`%2f`, `..`, `\` y métodos no esperados (`OPTIONS`, `PUT`, `DELETE`, `HEAD` en `/api/*`) son rechazadas con `404`/`405` (o `401`/`403` si carecen de cookie/CSRF). *(Observaciones menores no disruptivas de la lista cerrada: `OpaqueIdRegistry` no revoca carpetas eliminadas ni modelos no indexados, `H4-08`, y `GET /?foo=bar` entra al handshake, `H4-10`.)*
- **Invariante 15 (Incumple):** `validate_host_header` (`server.rs:790`, `security.rs:170-186`) sí se ejecuta en toda petición antes de enrutar o leer cuerpos, y `validate_mutating_headers` (`server.rs:813-818`, `security.rs:189-239`) valida `Origin`, `X-SpeedIA-CSRF` y `Sec-Fetch-Site` en todo método distinto de `GET`/`HEAD` antes de leer el cuerpo. Sin embargo, **`handle_post_engine_stop` (`server.rs:1273-1285`) no valida `Content-Type` antes de llamar a `read_bounded_body`**, y `validate_json_content_type` (`security.rs:243`) no rechaza cabeceras `Content-Type` duplicadas (`H4-03`).
- **Invariante 16 (Cumple parcialmente / Con salvedades):** `SecretToken::generate()` (`security.rs:75-81`) extrae 32 bytes de `getrandom`, oculta el secreto en `Debug`/`Display` (`security.rs:99-109`, `dto.rs:30-47`), compara con SHA-256 + `subtle::ConstantTimeEq` (`security.rs:127-130`), `configure_web_panel_for_state` (`lib.rs:3402-3408`) jamás guarda el token en `engine.json`, y `rotate_token()`/`stop()` invalidan sesiones y SSE activos (`server.rs:202-207, 242-256, 705-712`). *Salvedades:* el token es reutilizable indefinidamente en contradicción con la etiqueta «de un solo uso» y las sesiones no expiran (`H4-06`); rotar no limpia `AuthRateLimiter`, provocando autobloqueo `429` (`H4-01`); y la cookie `speedia_session` es enviada por el navegador a otros puertos de `127.0.0.1` (`H4-05`).
- **Invariante 17 (Incumple):** `GET /api/telemetry` (`server.rs:835-841`) y SSE `telemetry_sample` (`server.rs:368-375`) no pasan `engine_status` por `redact_local_paths`, filtrando rutas de `manager.rs:1203-1269`; además, `redact_local_paths` (`security.rs:499-755`) deja pasar rutas sin comillas con espacios, `file://`, `//server/share`, montajes Unix no listados, rutas relativas/`~`, comillas simples escapadas de `format_command_line` y comillas invertidas (`H4-02`).
- **Invariante 18 (Cumple parcialmente / Con salvedades):** `handle_post_engine_start` (`server.rs:1231-1247`) delega en `lifecycle_options_from_settings` + `launch_with_profile_for_state` (`lib.rs:2539-2609`) → `start_engine_blocking` (`lib.rs:1997-2052`) → `manager.start`, compartiendo `ApprovedEngineBinary`, `config.validate()`, `options.validate()`, `ensure_tuner_not_running`, `SystemGuard` e `InstanceLock`. *Salvedades:* ventana TOCTOU entre `ensure_tuner_not_running` y `manager.start` (fuera de `lifecycle_lock`), falta de difusión SSE de `tuner_running` desde `start_autotune` (`H4-04`), y persistencia prematura de `active_profile_id`/`engine.json` antes de confirmar el arranque (residuo ya anotado en `BACKLOG_AUDITORIA.md`).
- **Invariante 19 (Cumple parcialmente / Con salvedades):** Todos los topes numéricos están presentes en código (`security.rs:25-60`, `server.rs:638-675, 1109-1145, 1306-1385`) y ejercitados parcialmente en `web_panel_security.rs:514-649`. *Salvedades:* `AuthRateLimiter` global vulnerable a bloqueo cross-site y autobloqueo (`H4-01`); agotamiento de los 8 permisos TCP por clientes no autenticados lentos, retención indefinida de plazas SSE por clientes lentos y bloqueo del apagado por `spawn_blocking` no cancelables (`H4-07`); sesiones expulsadas que conservan SSE abiertos (`H4-06`); y ausencia de cota total de bytes en `GET /api/logs` (`H4-09`).
- **Invariante 26 (Incumple):** El enlace de chat en `WebPanelView.tsx:188-195, 443-453` cumple al 100 % (solo visible con `llama_cpp` en estado `running` y endpoint validado; con Ollama muestra «Copiar URL de la API» y `ollama run`), y `validate_web_panel_start_engine` (`server.rs:1156-1177`) rechaza `POST /api/engine/start` cuando Ollama es preferido o está en marcha. Sin embargo, **`POST /api/engine/stop` (`server.rs:1273-1299`) detiene un motor distinto del elegido sin comprobación alguna** (con el botón habilitado en `WebPanelView.tsx:433-439`), y la ventana TOCTOU en `POST /api/engine/start` (`server.rs:1231-1247` → `lib.rs:2010, 2049`) permite sobrescribir `active_engine_kind` y detener un Ollama recién iniciado (`H4-04`).

---

## 4. Comportamientos del código no mencionados (o en conflicto) en `CONTEXTO_AUDITORIA_SpeedIA.md` y documentación

1. **Redirección `302 Found` en lugar de `303 See Other`:** `server.rs:941` emite `302 Found` en `GET /?t=<token>`, mientras `SECURITY.md:30` documenta `303 See Other`.
2. **Token de handshake reutilizable y sesiones sin expiración:** `docs/WEB_PANEL.md:17` y `ui/src/i18n/locales/en.json:777` describen «One-time access URL», pero el token es reutilizable hasta rotación/apagado (`server.rs:911-947`) y las sesiones no tienen TTL (`H4-06`).
3. **Expulsión FIFO al superar 16 sesiones sin cerrar SSE:** `CONTEXTO_AUDITORIA_SpeedIA.md` y `SECURITY.md` mencionan el límite de 16 sesiones sin especificar si evicta o rechaza; el código (`server.rs:195-198`) expulsa silenciosamente la sesión más antigua (FIFO) dejando su SSE abierto (`H4-06`).
4. **Registro automático de modelos no indexados en `OpaqueIdRegistry`:** `sanitize_status` (`server.rs:297-306`) registra cualquier `active_model` de `llama.cpp` lanzado en el escritorio aunque no pertenezca a `model_folders`, y nunca revoca carpetas eliminadas (`H4-08`).
5. **Reinicio de `llama.cpp` ya en marcha desde `POST /api/engine/start`:** Aunque `WebPanelView.tsx:425` deshabilita «Lanzar» cuando `isActive == true`, el servidor (`server.rs:1156-1248`) permite `POST /api/engine/start` mientras `llama.cpp` ya está corriendo, deteniendo el proceso actual y arrancando el nuevo modelo/perfil (a diferencia del caso Ollama, que se rechaza con `409`).
6. **`POST /api/engine/stop` acepta peticiones sin `Content-Type` y detiene Ollama:** En conflicto con Invariante 15, Invariante 26, `SECURITY.md:44` y el propio banner de `WebPanelView.tsx:480-484` (`H4-03`, `H4-04`).
7. **Peticiones `GET /?cualquier_param=1` redirigidas al handshake de token:** Incluso con cookie válida, `server.rs:799` las rechaza con `401` e incrementa `AuthRateLimiter` (`H4-10`).
8. **Respuesta `503` de límite de conexiones sin cabeceras de seguridad:** En conflicto con `SECURITY.md:47` (`server.rs:643-646`, `H4-10`).
9. **La vista `web_unauthenticated` en `App.tsx:1401-1439` es inalcanzable tras un acceso sin cookie:** Porque `GET /` (`index.html`) exige cookie previa en `server.rs:807` (`H4-10`).
10. **Lectura síncrona de `engine.json` y `profiles.json` en cada `GET /api/status` y evento SSE `engine_status`:** `sanitize_status` (`server.rs:307-311, 338`) lee ambos archivos de disco sin locks IO en cada consulta o difusión (`H4-09`).
11. **`build.rs` genera tabla vacía si falta `ui/dist`:** Si se compila `src-tauri` sin ejecutar `npm run build` antes, `src-tauri/build.rs:76-78` genera `EMBEDDED_UI_ASSETS = &[]` sin error de compilación y el panel devuelve `404` en `/`.
12. **Referencias heredadas a Windows y solo `llama.cpp` en `SECURITY.md:8-12` y `docs/WEB_PANEL.md:37`:** No actualizadas tras la Etapa 8 (Ollama, Linux y macOS).

---

## 5. Aspectos no determinables estáticamente y plan de verificación

Los siguientes puntos dependen del comportamiento efectivo de navegadores, sistemas operativos o ejecución en vivo y **no son determinables únicamente mediante análisis estático**:

1. **Interacción real de Private Network Access (PNA) y `SameSite=Strict` en distintos navegadores (`H4-01`, `H4-05`):**
   - *Qué no se puede determinar estáticamente:* qué navegadores concretos (Chromium con/sin PNA activo, Firefox, Safari en macOS, Edge) permiten sin diálogo peticiones `no-cors` desde un sitio HTTP/HTTPS hacia `http://127.0.0.1:<puerto>`, y cómo gestionan el reintento de `EventSource` al cerrarse el flujo en la rotación de token.
   - *Cómo comprobarlo:* levantar el panel web con puerto fijo en Windows, Linux y macOS; abrir una página de prueba en otro dominio (HTTP y HTTPS) que dispare 5 `fetch(..., { mode: "no-cors" })` hacia `http://127.0.0.1:<puerto>/?t=x` y comprobar si el acceso legítimo recibe `429`; abrir además 2–3 pestañas autenticadas, pulsar «Rotar token» en el escritorio y medir si el nuevo enlace queda bloqueado con `429`.
2. **Comportamiento exacto de `hyper 1.13.1` ante socket TCP abierto con 0 bytes y `Transfer-Encoding: chunked` con trailers o chunks malformados:**
   - *Qué no se puede determinar sin ejecutar pruebas contra `hyper 1.13.1`:* el momento exacto en que `header_read_timeout` expira cuando un cliente completa el handshake TCP pero no envía ningún byte (`0` bytes vs cabeceras parciales probadas en `web_panel_security.rs:560`), y el tamaño efectivo de búfer TCP de loopback antes de disparar `TimedTcpStream::poll_write` en Windows/Linux/macOS.
   - *Cómo comprobarlo:* añadir pruebas en `src-tauri/tests/web_panel_security.rs` que (a) abran un `TcpStream` sin escribir ningún byte y midan el cierre en `~header_read_timeout`; (b) envíen `POST /api/engine/start` con `Transfer-Encoding: chunked` válido, > 16 KiB, lento (slow-body chunked) y malformado; (c) conecten un cliente SSE que lea 1 byte cada 2 s o 0 bytes y verifiquen cuánto tarda en liberarse la plaza SSE.
3. **Empaquetado real de `ui/dist` en `EMBEDDED_UI_ASSETS` y comportamiento de `WebPanelView` en Linux y macOS:**
   - *Qué no se puede determinar estáticamente:* que los paquetes nativos (`.deb`, AppImage, `.dmg`, instalador Windows) incluyan siempre un `ui/dist` actualizado y que la copia al portapapeles (`navigator.clipboard.writeText` sobre HTTP `127.0.0.1` en Firefox/Safari) y el enlace `target="_blank"` funcionen sin bloqueos de política de contexto seguro.
   - *Cómo comprobarlo:* ejecutar el binario empaquetado en máquinas reales Windows, Linux y macOS, habilitar el panel web, abrir la URL en el navegador predeterminado, verificar carga completa de JS/CSS sin errores de CSP en consola, probar «Copiar URL», «Abrir interfaz de chat» (con `llama.cpp`) y «Copiar URL de la API» (con Ollama), y confirmar mediante `ss`/`netstat`/`lsof` que el listener solo existe en `127.0.0.1`.
