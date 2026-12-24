# Security Policy

## Privacy & Local-Only Design

SpeedIA is designed to keep your hardware data, models, prompts, and benchmark results strictly on your machine:

- **Zero telemetry:** SpeedIA never sends usage analytics or telemetry.
- **Loopback only:** Managed `llama-server` instances, managed `Ollama` instances (`OLLAMA_NO_CLOUD=1`, stripping inherited `OLLAMA_*` variables except a validated local `OLLAMA_MODELS` directory per Decision D42), and the optional Local Web Panel bind exclusively to IPv4 loopback `127.0.0.1` (never `0.0.0.0`, `localhost`, or `::1`).
- **Minimal network access:** External network requests are limited to checking and downloading official `ggml-org/llama.cpp` releases when explicitly requested by the user. Local HTTP calls are strictly restricted to loopback `127.0.0.1` (`/health`, `/slots`, `/metrics`, and Ollama `/api/*`) with proxies bypassed, redirects disabled (`Policy::none()`), and bounded response bodies.
- **Verified downloads:** Release downloads enforce HTTPS with an explicit GitHub host/redirect allowlist, verify exact byte size and published SHA-256 checksums before extraction, and require separate explicit user confirmation before executing downloaded binaries.
- **Minimal Tauri capabilities & strict CSP:** The desktop WebView grants only `core:event:allow-listen` and `core:event:allow-unlisten`, runs file/folder pickers strictly in Rust, and enforces `default-src 'none'` with no `'unsafe-inline'`.
- **Reversible OS changes:** Temporary OS adjustments (power plan and engine process priority) are persisted atomically to a locked restoration journal (`restore.json`) before applying and reverted on stop, exit, or crash recovery.
- **Process containment (Decision D43):** On Windows, engines and helpers run inside a Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`). On Linux, children run in an isolated process group (`setpgid(0, 0)`) with `PR_SET_PDEATHSIG(SIGTERM)` (which covers direct children only and is not inherited by grandchildren such as `ollama runner`). On **macOS**, `PR_SET_PDEATHSIG` does not exist; SpeedIA cleanly terminates the isolated process group on normal stop/exit, but **if SpeedIA is force-killed (`SIGKILL`) or crashes abruptly, the child engine process may remain running**.

---

## Local Web Panel Threat Model & Controls (Decisions D21–D30)

The Local Web Panel (`src-tauri/src/web_panel/`) is **disabled by default** and opt-in from the desktop window. Because any local HTTP listener can be targeted by malicious websites open in the user's browser (via CSRF, cross-origin requests, or DNS rebinding) or by local abuse, SpeedIA enforces layered defenses on the server:

### 1. Loopback-Only Binding & No TLS Rationale (D24, D30)
- The server binds **strictly to `127.0.0.1`** and refuses to start if configured with any other address (`localhost`, `::1`, `0.0.0.0`, or LAN IPs).
- **Why HTTP without TLS (D30):** Because traffic never leaves the local machine's loopback interface (`127.0.0.1`), TLS does not protect against a compromised local OS user while introducing self-signed certificate trust-store risks and UX friction.
- **Critical warning — NEVER expose the Local Web Panel to a network:** Do **not** reverse-proxy, tunnel, or forward the panel port to a LAN, VPN, or the public internet (e.g., via nginx, Caddy, ngrok, Cloudflare Tunnel, or SSH port forwarding). Doing so breaks the loopback trust boundary, transmits session cookies and tokens in plaintext over the network, and is explicitly unsupported.

### 2. Authentication & Session Lifecycle (D25, D29)
- Each activation generates a fresh **32-byte token** from the OS cryptographic random number generator (`getrandom`).
- The token is kept **exclusively in memory**: it is never written to `engine.json` or any other file, never written to logs, and redacted (`[REDACTED]`) in `Debug`/`Display` implementations.
- Verification uses constant-time comparison (`SHA-256` digest + `subtle::ConstantTimeEq`).
- First access via `GET /?t=<token>` consumes the one-time token immediately (subsequent reuse returns `401 Unauthorized`), exchanges it for a random session cookie (`HttpOnly; SameSite=Strict; Path=/; Max-Age=43200`, **12-hour absolute expiration**), and returns **`302 Found`** redirecting to `/` so the token is stripped from the browser URL bar. Use **Generate New Link** in the desktop app to issue a fresh one-time URL without invalidating existing sessions.
- Every API route and SSE stream requires a valid, unexpired session cookie. Sessions evicted by the 16-session cap or reaching their 12-hour expiration have their open SSE streams terminated immediately.
- Clicking **Rotate Token** (or disabling the panel / quitting SpeedIA) immediately invalidates all active sessions and disconnects open SSE streams.

### 3. Anti-DNS-Rebinding, Anti-CSRF & Strict Headers (D26, D28)
- **Trust limitation — cookies on `127.0.0.1` are shared across ports (Decision D41):** Browsers do not isolate HTTP cookies by port (RFC 6265bis), so the `speedia_session` cookie for `127.0.0.1` is automatically sent by the browser to other local HTTP services you visit on `127.0.0.1:<other_port>` (including `llama-server`, local development servers, or forwarded Docker/WSL2 ports). Browser requests from another port (`Sec-Fetch-Site: same-site`) to `/api/*`, `/events`, and subresources are rejected with `403 Forbidden`, and you should avoid visiting untrusted web apps hosted on `127.0.0.1` and rotate the token when done.
- **Anti-DNS-rebinding & CSRF:** Every request must carry exact `Host: 127.0.0.1:<active_port>`; `/api/*`, `/events`, and subresources require `Sec-Fetch-Site: same-origin` whenever the header is present; top-level `GET /` navigation allows `same-origin` or `none` (`navigate`).
- **State-changing requests (`POST`):** Both `POST /api/engine/start` and `POST /api/engine/stop` must carry:
  1. Valid `HttpOnly` session cookie.
  2. Exact `Origin: http://127.0.0.1:<active_port>`.
  3. Per-session custom header `X-SpeedIA-CSRF` matching the session's CSRF secret (verified in constant time).
  4. `Sec-Fetch-Site: same-origin` whenever the header is sent by the browser.
  5. Exactly one `Content-Type: application/json` header (duplicate headers are rejected with `415 Unsupported Media Type`) validated **before** reading the body.
- **`llama.cpp`-only control (Decision D40):** Both `POST /api/engine/start` and `POST /api/engine/stop` return `409 Conflict` whenever Ollama is the selected engine or currently running.
- **Zero CORS headers:** The server never emits `Access-Control-Allow-*` headers.
- **Response hardening:** Every response (including `503 Service Unavailable` connection-limit responses and `405 Method Not Allowed`) includes `Cache-Control: no-store`, `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`, `Referrer-Policy: no-referrer`, and the same strict CSP as the desktop app.
- **Embedded assets only (D28):** Static UI files are embedded into the binary at compile time (`src-tauri/build.rs`); the server never reads the local filesystem to serve web assets and rejects `..`, `%`, `\`, NUL, and malformed paths.

### 4. Closed Route Allowlist & Opaque Identifiers (D21, D22, D23)
- **Allowed endpoints only:** `GET /`, embedded UI assets, `GET /api/{session,status,telemetry,models,profiles,logs}`, `GET /events` (SSE), `POST /api/engine/start`, and `POST /api/engine/stop`. Any other route returns `404` and any disallowed method returns `405`.
- **No administrative or path-taking routes (D22):** Engine downloads/acceptance, custom binary selection, folder management, profile CRUD/import/export, autotuning, cache clearing, and OS safety toggles exist **only** in the desktop window and are completely absent from the HTTP server.
- **Opaque IDs & path redaction (D23, H4-02, H4-08):** `/api/models` and `/api/profiles` emit server-derived opaque IDs (`m_<24hex>`, `p_<24hex>`) and strip full filesystem paths (as do `/api/status`, `/api/telemetry`, SSE `telemetry_sample`, and bounded `/api/logs`). `POST /api/engine/start` revalidates opaque IDs against current `model_folders` (rejecting symlinks and removed folders) and existing profiles under `engine_lifecycle_coord`; rotating the token regenerates the opaque ID registry.

### 5. Abuse & Resource Limits (D27, D39)
- Maximum **8 concurrent HTTP connections** (excess connections immediately receive `503 Service Unavailable`) and maximum **4 concurrent SSE streams** (slow clients that repeatedly fill their queue are disconnected).
- Maximum **8 KiB** HTTP headers (max 32 headers), **16 KiB** POST body cap (`413 Payload Too Large`), and strict header/body/write timeouts (`408 Request Timeout` / connection termination against slowloris clients).
- Sliding-window auth rate limiter (Decision D39): **5 failed explicit authentication attempts per 60 seconds** trigger a **60-second lockout (`429 Too Many Requests`)**. Cross-site/same-site requests are rejected with `403` before auth without counting, missing credentials without `?t=` do not count, and rotating the token resets the limiter.

### 6. Trust Boundaries
- The Local Web Panel protects against remote websites, cross-origin/CSRF attacks, DNS rebinding, and unauthenticated local probing.
- It does **not** protect against malware or another process already running as the same local OS user with permission to read process memory, inspect browser cookies, or drive the desktop UI directly.

---

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities.

Instead, report vulnerabilities privately through **GitHub Security Advisories** for this repository:
- <https://github.com/DAHL13/SpeedIA-local-AI-tuner-launcher/security/advisories/new>

Include steps to reproduce, affected version/commit, and any potential impact. We will acknowledge reports promptly and coordinate a fix before public disclosure.
