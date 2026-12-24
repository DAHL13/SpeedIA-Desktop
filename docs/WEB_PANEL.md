# SpeedIA — Local Web Panel (`127.0.0.1`)

SpeedIA includes an optional, hardened **Local Web Panel** that lets you monitor live status, telemetry, and engine logs—and start or stop already-indexed models with saved profiles—directly from a browser tab on the **same computer**.

> **Disabled by default:** The web panel never starts unless you explicitly enable it in the SpeedIA desktop application.

---

## 1. How to Enable and Open the Web Panel

1. Open the **SpeedIA desktop application**.
2. Locate the **Local Web Panel (127.0.0.1)** card (available in both Simple Mode and Advanced Mode).
3. *(Optional)* Enter a fixed TCP port (`1`–`65535`), or leave it blank for an automatically assigned ephemeral port.
4. Toggle **Enable local web panel on 127.0.0.1** on.
   - Only your enabled preference and optional port number are persisted in `engine.json`.
   - The 32-byte access token is generated fresh in memory from the OS cryptographic RNG on every activation and is **never** written to disk or logs.
5. Click **Copy URL** next to **One-time access URL** (`http://127.0.0.1:<port>/?t=<token>`) and paste it into a local browser (Edge, Chrome, Firefox, etc.).
6. On first load, SpeedIA verifies the token in constant time, **consumes the one-time token** immediately so the URL cannot be reused, sets a session cookie (`HttpOnly; SameSite=Strict; Path=/; Max-Age=43200`, valid for 12 hours), and responds with **`302 Found`** redirecting to `http://127.0.0.1:<port>/` so the token is stripped from the address bar and browser history. To open another browser session without closing existing ones, click **Generate New Link**.

---

## 2. What You Can (and Cannot) Do in the Web Panel

To minimize the browser-exposed attack surface (Decisions **D21–D23**), the web panel enforces a **closed allowlist** on the server:

### Allowed in the Local Web Panel (D21, D32, D34)
- View engine status (including both the running `engine_kind` and desktop `preferred_engine_kind`), active endpoint, and recent engine logs (without revealing local log file paths).
  - The **Open Chat UI** link (`http://127.0.0.1:<port>`) appears **only** when `llama.cpp` is currently running (D32). If Ollama is running, the panel shows **Copy API URL** and the `ollama run <model>` hint (with `OLLAMA_HOST=127.0.0.1:<port>` for non-default ports).
- View live telemetry (`CPU`, `RAM`, `GPU`, `tokens/s`, temperatures, and bounded history chart) streamed via Server-Sent Events (`GET /events`).
- List indexed models (name, size, quantization, fit status, performance—**zero full filesystem paths**) and available profiles using opaque server-generated IDs (`m_<hex>` / `p_<hex>`) with explicit **Measured** / **Partial X/Y** / **Estimated** speed labels (`H6-07`).
- **Start** (`POST /api/engine/start`) an indexed `llama.cpp` model with a profile using opaque IDs, and **Stop** (`POST /api/engine/stop`) the running `llama.cpp` server.
  - **Engine guard (D34, D40):** The local web panel controls **only `llama.cpp`** — it neither starts **nor stops** Ollama. If Ollama is the selected engine in the desktop app or is currently running, both **Launch** and **Stop** buttons are disabled and both `POST /api/engine/start` and `POST /api/engine/stop` are rejected on the server with HTTP `409 Conflict` without switching engines or stopping Ollama.

### Never Exposed in the Web Panel (D22 — Desktop Only)
- Downloading or accepting `llama.cpp` binaries
- Selecting custom executable paths or browsing arbitrary files
- Adding or removing model folders
- Importing, exporting, saving, or deleting profiles
- Starting, cancelling, or clearing autotune benchmarks/checkpoints/caches
- Changing OS safety settings (power plan, process priority, dry-run)

Even if someone crafts direct HTTP requests to non-allowlisted paths or sends file paths in JSON payloads, the server rejects them with `400`, `404`, or `405` without executing anything.

---

## 3. Rotating the Token & Stopping the Server

- **Rotate Token:** Click **Rotate Token** in the desktop app to generate a new 32-byte token immediately. All existing browser sessions and open SSE streams are invalidated right away.
- **Disable / Quit:** Unchecking **Enable local web panel** or quitting SpeedIA cleanly stops the HTTP listener and disconnects all clients.
- **Zero idle polling (D16):** Telemetry sampling runs for the web panel only while at least one authenticated SSE client is connected (or the desktop telemetry panel is open / engine is active). Closing the browser tab or rotating the token drops the active SSE count to `0` and returns telemetry to zero background polling.

---

## 4. Security Warning — Do Not Expose to a Network (D30)

The Local Web Panel intentionally uses **plain HTTP over `127.0.0.1` without TLS** because traffic never leaves your machine's loopback interface.

- **Do NOT** place a reverse proxy (nginx, Caddy, Cloudflare Tunnel, ngrok, SSH remote port-forward, etc.) in front of the web panel to expose it on your LAN or the internet.
- **Cookie sharing across `127.0.0.1` ports (Decision D41):** Browsers do not isolate HTTP cookies by port (RFC 6265bis). If you visit another local web server on `127.0.0.1:<other_port>` (such as `llama-server`, a dev server, or a forwarded container port), the browser will also send the `speedia_session` cookie to that port. SpeedIA rejects `Sec-Fetch-Site: same-site`/`cross-site` requests to `/api/*` and `/events` with `403 Forbidden`, and you should rotate the token after finishing or avoid untrusted local servers on `127.0.0.1`.
- SpeedIA enforces exact `Host: 127.0.0.1:<port>` and `Origin: http://127.0.0.1:<port>` headers, zero CORS headers, per-session `X-SpeedIA-CSRF`, `Sec-Fetch-Site: same-origin`, `Cache-Control: no-store`, strict CSP, max 8 concurrent connections, header/body size caps, read/write timeouts, and a 60-second lockout after 5 failed auth attempts per minute.

For the full threat model and engineering details, see [SECURITY.md](../SECURITY.md).
