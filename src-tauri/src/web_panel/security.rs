//! Cryptographic token, constant-time validation, CSRF/DNS-rebinding guards,
//! strict security headers, and auth rate limiting for the local web panel (Decisions D24–D28).

use std::collections::VecDeque;
use std::fmt;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use http::header::{self, HeaderMap, HeaderName, HeaderValue};
use sha2::{Digest, Sha256};
use speedia_engine::{EngineSettings, SpeediaPaths};
use subtle::ConstantTimeEq;

/// Strictly allowed bind host for the local web panel (Decision D24, aligned with D3).
pub const WEB_PANEL_BIND_HOST: &str = "127.0.0.1";

/// Session cookie name issued after validating `GET /?t=<token>` (Decision D25).
pub const SESSION_COOKIE_NAME: &str = "speedia_session";

/// Custom per-session CSRF header required on every state-changing `POST` request (Decision D26).
pub const CSRF_HEADER_NAME: &str = "x-speedia-csrf";

/// Maximum simultaneous TCP connections accepted by the local web panel (Decision D27).
pub const MAX_CONCURRENT_CONNECTIONS: usize = 8;

/// Maximum concurrent SSE event streams (leaves connection slots for API/UI requests).
pub const MAX_SSE_CLIENTS: usize = 4;

/// Maximum active authenticated sessions held in memory.
pub const MAX_ACTIVE_SESSIONS: usize = 16;

/// Absolute lifetime for an authenticated web panel session (Decision D38: 12 hours).
pub const SESSION_ABSOLUTE_TTL: Duration = Duration::from_secs(12 * 60 * 60);

/// Maximum total bytes accepted for HTTP request line + headers (Decision D27: 8 KiB).
pub const MAX_HEADER_BYTES: usize = 8 * 1024;

/// Maximum number of HTTP headers accepted per request.
pub const MAX_HEADERS_COUNT: usize = 32;

/// Maximum HTTP request body size accepted on state-changing `POST` routes (Decision D27: 16 KiB).
pub const MAX_BODY_BYTES: usize = 16 * 1024;

/// Maximum serialized SSE event payload size (16 KiB).
pub const MAX_SSE_EVENT_BYTES: usize = 16 * 1024;

/// Maximum failed authentication attempts permitted within [`AUTH_FAILURE_WINDOW`] before lockout (Decision D27).
pub const MAX_AUTH_FAILURES_PER_MINUTE: usize = 5;

/// Maximum invalid/expired session cookie attempts permitted within [`AUTH_FAILURE_WINDOW`]
/// before throttling cookie auth (kept higher than handshake limit so a parallel `loadAll()`
/// burst with a stale cookie never locks out the user or blocks new token links — SPD-06).
pub const MAX_COOKIE_FAILURES_PER_MINUTE: usize = 20;

/// Sliding window for counting authentication failures (Decision D27: 60 seconds).
pub const AUTH_FAILURE_WINDOW: Duration = Duration::from_secs(60);

/// Temporary lockout duration after exceeding [`MAX_AUTH_FAILURES_PER_MINUTE`] (60 seconds).
pub const AUTH_LOCKOUT_DURATION: Duration = Duration::from_secs(60);

/// Default timeout for receiving the complete HTTP request headers.
pub const DEFAULT_HEADER_READ_TIMEOUT: Duration = Duration::from_secs(5);

/// Default timeout for reading a bounded `POST` request body.
pub const DEFAULT_BODY_READ_TIMEOUT: Duration = Duration::from_secs(5);

/// Default timeout for writing HTTP response chunks to a connected client.
pub const DEFAULT_WRITE_TIMEOUT: Duration = Duration::from_secs(5);

/// Strict Content-Security-Policy matching Tauri's desktop policy (Decision D28).
pub const WEB_PANEL_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; font-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// 32-byte cryptographically random secret whose `Debug`/`Display` always print `[REDACTED]`.
#[derive(Clone)]
pub struct SecretToken {
    raw: [u8; 32],
    hex: String,
}

impl SecretToken {
    /// Generates a fresh 32-byte secret directly from the OS CSPRNG (Decision D25).
    pub fn generate() -> Result<Self, String> {
        let mut raw = [0u8; 32];
        getrandom::fill(&mut raw)
            .map_err(|err| format!("OS cryptographic RNG unavailable: {err}"))?;
        let hex = encode_lower_hex(&raw);
        Ok(Self { raw, hex })
    }

    /// Exposes the lowercase hex representation exclusively for building authenticated URLs,
    /// `Set-Cookie` headers, or session CSRF payloads. Never log this value.
    pub fn expose_secret(&self) -> &str {
        &self.hex
    }

    /// Returns the raw 32-byte secret for keyed opaque ID derivation.
    pub fn raw_bytes(&self) -> &[u8; 32] {
        &self.raw
    }

    /// Compares `candidate` against this secret in constant time using SHA-256 + `subtle::ConstantTimeEq`.
    pub fn ct_matches(&self, candidate: &str) -> bool {
        if candidate.is_empty() {
            return false;
        }
        ct_eq_str(candidate, &self.hex)
    }
}

impl fmt::Debug for SecretToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl fmt::Display for SecretToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

/// Encodes bytes as lowercase hexadecimal.
pub fn encode_lower_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for &b in bytes {
        out.push(HEX[usize::from(b >> 4)] as char);
        out.push(HEX[usize::from(b & 0x0f)] as char);
    }
    out
}

/// Constant-time string comparison without leaking secret length via early return.
pub fn ct_eq_str(a: &str, b: &str) -> bool {
    let digest_a = Sha256::digest(a.as_bytes());
    let digest_b = Sha256::digest(b.as_bytes());
    bool::from(digest_a.as_slice().ct_eq(digest_b.as_slice()))
}

/// Derives an opaque, non-reversible, per-session identifier (`<prefix>_<24 hex chars>`)
/// from a secret key and canonical internal value (Decision D23).
pub fn derive_opaque_id(prefix: char, secret: &[u8; 32], domain: &str, value: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(secret);
    hasher.update(b":");
    hasher.update(domain.as_bytes());
    hasher.update(b":");
    hasher.update((value.len() as u64).to_le_bytes());
    hasher.update(value.as_bytes());
    let digest = hasher.finalize();
    let hex = encode_lower_hex(&digest[..12]);
    format!("{prefix}_{hex}")
}

/// Validates that an incoming opaque identifier has exact format `<prefix>_<24 lowercase hex>`.
pub fn is_valid_opaque_id(id: &str, expected_prefix: char) -> bool {
    let Some(rest) = id
        .strip_prefix(expected_prefix)
        .and_then(|s| s.strip_prefix('_'))
    else {
        return false;
    };
    rest.len() == 24 && rest.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Strictly validates the configured bind address (Decision D24: only `127.0.0.1` is accepted).
pub fn validate_bind_host(host: &str) -> Result<Ipv4Addr, String> {
    if host != WEB_PANEL_BIND_HOST {
        return Err(format!(
            "Refusing to start local web panel on '{host}': only {WEB_PANEL_BIND_HOST} is permitted."
        ));
    }
    Ok(Ipv4Addr::LOCALHOST)
}

/// Validates the HTTP `Host` header against exact `127.0.0.1:<port>` (Decision D26: DNS rebinding defense).
pub fn validate_host_header(headers: &HeaderMap, port: u16) -> Result<(), &'static str> {
    let mut values = headers.get_all(header::HOST).iter();
    let Some(first) = values.next() else {
        return Err("missing Host header");
    };
    if values.next().is_some() {
        return Err("duplicate Host header");
    }
    let Ok(host_str) = first.to_str() else {
        return Err("invalid Host header encoding");
    };
    let expected = format!("{WEB_PANEL_BIND_HOST}:{port}");
    if host_str != expected && !(port == 80 && host_str == WEB_PANEL_BIND_HOST) {
        return Err("Host header does not match 127.0.0.1:<port>");
    }
    Ok(())
}

/// Validates `Origin`, `X-SpeedIA-CSRF`, and optional `Sec-Fetch-Site` headers on state-changing `POST` requests (Decision D26).
pub fn validate_mutating_headers(
    headers: &HeaderMap,
    port: u16,
    expected_csrf: &SecretToken,
) -> Result<(), &'static str> {
    let mut origins = headers.get_all(header::ORIGIN).iter();
    let Some(origin_val) = origins.next() else {
        return Err("missing Origin header");
    };
    if origins.next().is_some() {
        return Err("duplicate Origin header");
    }
    let Ok(origin_str) = origin_val.to_str() else {
        return Err("invalid Origin header encoding");
    };
    let expected_origin = format!("http://{WEB_PANEL_BIND_HOST}:{port}");
    let expected_origin_default = format!("http://{WEB_PANEL_BIND_HOST}");
    if origin_str != expected_origin && !(port == 80 && origin_str == expected_origin_default) {
        return Err("Origin header mismatch");
    }

    let csrf_name = HeaderName::from_static(CSRF_HEADER_NAME);
    let mut csrf_vals = headers.get_all(&csrf_name).iter();
    let Some(csrf_val) = csrf_vals.next() else {
        return Err("missing X-SpeedIA-CSRF header");
    };
    if csrf_vals.next().is_some() {
        return Err("duplicate X-SpeedIA-CSRF header");
    }
    let Ok(csrf_str) = csrf_val.to_str() else {
        return Err("invalid X-SpeedIA-CSRF header encoding");
    };
    if !expected_csrf.ct_matches(csrf_str) {
        return Err("invalid X-SpeedIA-CSRF token");
    }

    let sfs_name = HeaderName::from_static("sec-fetch-site");
    let mut sfs_vals = headers.get_all(&sfs_name).iter();
    if let Some(first_sfs) = sfs_vals.next() {
        if sfs_vals.next().is_some() {
            return Err("duplicate Sec-Fetch-Site header");
        }
        let Ok(sfs_str) = first_sfs.to_str() else {
            return Err("invalid Sec-Fetch-Site header");
        };
        if sfs_str != "same-origin" {
            return Err("Sec-Fetch-Site is not same-origin");
        }
    }

    Ok(())
}

/// Dedicated Content-Security-Policy for the authenticated `/chat/` reverse proxy (SPD-02).
///
/// Scoped exclusively to `/chat/*` so `llama-server`'s embedded chat UI functions while keeping
/// the main web panel CSP strictly `default-src 'none'`.
pub const CHAT_PROXY_CSP: &str = "default-src 'self'; script-src 'self' 'unsafe-inline' 'unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; connect-src 'self'; worker-src 'self' blob:; object-src 'none'; base-uri 'self'; frame-ancestors 'none'";

/// Validates `Origin` and optional `Sec-Fetch-Site` on mutating requests routed through `/chat/*`
/// (SPD-02). Does not require `X-SpeedIA-CSRF` because `llama.cpp`'s embedded UI does not send it.
pub fn validate_chat_proxy_mutating_headers(
    headers: &HeaderMap,
    port: u16,
) -> Result<(), &'static str> {
    let mut origins = headers.get_all(header::ORIGIN).iter();
    let Some(origin_val) = origins.next() else {
        return Err("missing Origin header");
    };
    if origins.next().is_some() {
        return Err("duplicate Origin header");
    }
    let Ok(origin_str) = origin_val.to_str() else {
        return Err("invalid Origin header encoding");
    };
    let expected_origin = format!("http://{WEB_PANEL_BIND_HOST}:{port}");
    let expected_origin_default = format!("http://{WEB_PANEL_BIND_HOST}");
    if origin_str != expected_origin && !(port == 80 && origin_str == expected_origin_default) {
        return Err("Origin header mismatch");
    }
    validate_same_origin_fetch_site(headers)
}

/// Applies strict security headers (and ZERO CORS headers) tailored for `/chat/*` proxy responses.
pub fn apply_chat_proxy_security_headers(
    mut builder: http::response::Builder,
) -> http::response::Builder {
    if let Some(headers) = builder.headers_mut() {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        headers.insert(
            HeaderName::from_static("x-content-type-options"),
            HeaderValue::from_static("nosniff"),
        );
        headers.insert(
            HeaderName::from_static("x-frame-options"),
            HeaderValue::from_static("DENY"),
        );
        headers.insert(
            HeaderName::from_static("referrer-policy"),
            HeaderValue::from_static("no-referrer"),
        );
        headers.insert(
            HeaderName::from_static("content-security-policy"),
            HeaderValue::from_static(CHAT_PROXY_CSP),
        );
    }
    builder
}

/// Extracts an allowlisted post-login redirect target from `GET /?t=<token>&next=<target>`.
/// Only `"chat"` -> `"/chat/"` is allowed; everything else falls back to `"/"`.
pub fn extract_safe_next_redirect(query: Option<&str>) -> &'static str {
    let Some(q) = query else {
        return "/";
    };
    let mut found_chat = false;
    for pair in q.split('&') {
        if let Some((key, val)) = pair.split_once('=')
            && key == "next"
        {
            if val == "chat" && !found_chat {
                found_chat = true;
            } else {
                return "/";
            }
        }
    }
    if found_chat { "/chat/" } else { "/" }
}

/// Validates that `Content-Type` is present exactly once and equals `application/json`.
pub fn validate_json_content_type(headers: &HeaderMap) -> Result<(), &'static str> {
    let mut vals = headers.get_all(header::CONTENT_TYPE).iter();
    let Some(val) = vals.next() else {
        return Err("missing Content-Type header");
    };
    if vals.next().is_some() {
        return Err("duplicate Content-Type header");
    }
    let Ok(raw) = val.to_str() else {
        return Err("invalid Content-Type header");
    };
    let media_type = raw.split(';').next().map(str::trim).unwrap_or("");
    if !media_type.eq_ignore_ascii_case("application/json") {
        return Err("Content-Type must be application/json");
    }
    Ok(())
}

/// Result of inspecting incoming `Cookie` headers for `speedia_session`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionCookiePresence {
    /// No `speedia_session` cookie was sent on the request.
    Absent,
    /// Exactly one well-formed `speedia_session` cookie value was sent.
    Present(String),
    /// A `speedia_session` cookie was empty, oversized, duplicated, or non-UTF-8.
    Malformed,
}

/// Requires `Sec-Fetch-Site: same-origin` when the header is present (rejecting `same-site`,
/// `cross-site`, `none`, duplicates, or malformed values). Used for `/api/*`, `/events`, and
/// static subresources before authentication (Decision D41 / H4-05).
pub fn validate_same_origin_fetch_site(headers: &HeaderMap) -> Result<(), &'static str> {
    let sfs_name = HeaderName::from_static("sec-fetch-site");
    let mut sfs_vals = headers.get_all(&sfs_name).iter();
    let Some(first_sfs) = sfs_vals.next() else {
        return Ok(());
    };
    if sfs_vals.next().is_some() {
        return Err("duplicate Sec-Fetch-Site header");
    }
    let Ok(sfs_str) = first_sfs.to_str() else {
        return Err("invalid Sec-Fetch-Site header");
    };
    if sfs_str != "same-origin" {
        return Err("Sec-Fetch-Site must be same-origin");
    }
    Ok(())
}

/// Validates `Sec-Fetch-Site` (and `Sec-Fetch-Mode` when `Sec-Fetch-Site: none`) before
/// authentication so cross-site/same-site requests are rejected with `403` without touching
/// [`AuthRateLimiter`] (Decision D39).
pub fn validate_fetch_site_before_auth(
    headers: &HeaderMap,
    is_token_handshake: bool,
) -> Result<(), &'static str> {
    let sfs_name = HeaderName::from_static("sec-fetch-site");
    let mut sfs_vals = headers.get_all(&sfs_name).iter();
    let Some(first_sfs) = sfs_vals.next() else {
        return Ok(());
    };
    if sfs_vals.next().is_some() {
        return Err("duplicate Sec-Fetch-Site header");
    }
    let Ok(sfs_str) = first_sfs.to_str() else {
        return Err("invalid Sec-Fetch-Site header");
    };
    match sfs_str {
        "same-origin" => Ok(()),
        "none" => {
            let mode_name = HeaderName::from_static("sec-fetch-mode");
            let mut mode_vals = headers.get_all(&mode_name).iter();
            if let Some(first_mode) = mode_vals.next() {
                if mode_vals.next().is_some() {
                    return Err("duplicate Sec-Fetch-Mode header");
                }
                let Ok(mode_str) = first_mode.to_str() else {
                    return Err("invalid Sec-Fetch-Mode header");
                };
                if mode_str != "navigate" {
                    return Err("Sec-Fetch-Site: none requires navigate mode");
                }
            } else if is_token_handshake {
                // Token handshake navigations with Sec-Fetch-Site: none must advertise navigate mode.
                return Err("Sec-Fetch-Site: none handshake requires Sec-Fetch-Mode: navigate");
            }
            Ok(())
        }
        _ => Err("Sec-Fetch-Site rejected"),
    }
}

/// Inspects `Cookie` headers for `speedia_session`, distinguishing absent cookies from
/// explicit malformed/duplicate attempts (Decision D39).
pub fn inspect_session_cookie(headers: &HeaderMap) -> SessionCookiePresence {
    let mut found: Option<String> = None;
    for header_val in headers.get_all(header::COOKIE) {
        let Ok(cookie_str) = header_val.to_str() else {
            return SessionCookiePresence::Malformed;
        };
        for pair in cookie_str.split(';') {
            let trimmed = pair.trim();
            let Some((name, value)) = trimmed.split_once('=') else {
                continue;
            };
            if name.trim() == SESSION_COOKIE_NAME {
                let v = value.trim();
                if v.is_empty() || v.len() > 128 || found.is_some() {
                    return SessionCookiePresence::Malformed;
                }
                found = Some(v.to_owned());
            }
        }
    }
    match found {
        Some(v) => SessionCookiePresence::Present(v),
        None => SessionCookiePresence::Absent,
    }
}

/// Extracts the single `speedia_session` cookie value from `Cookie` headers.
/// Returns `None` if absent, malformed, or duplicated.
pub fn extract_session_cookie(headers: &HeaderMap) -> Option<String> {
    match inspect_session_cookie(headers) {
        SessionCookiePresence::Present(v) => Some(v),
        SessionCookiePresence::Absent | SessionCookiePresence::Malformed => None,
    }
}

/// Returns `true` when the raw query string contains a `t` parameter (with or without value).
pub fn query_has_token_param(query: Option<&str>) -> bool {
    let Some(q) = query else {
        return false;
    };
    q.split('&').any(|pair| {
        if pair.is_empty() {
            return false;
        }
        let key = pair.split_once('=').map_or(pair, |(k, _)| k);
        key == "t"
    })
}

/// Extracts the single `t` query parameter used exclusively on the `GET /?t=<token>` handshake.
pub fn extract_query_token(query: Option<&str>) -> Option<String> {
    let q = query?;
    let mut found: Option<String> = None;
    for pair in q.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, val) = pair.split_once('=')?;
        if key == "t" {
            if val.is_empty()
                || val.len() > 128
                || !val
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                || found.is_some()
            {
                return None;
            }
            found = Some(val.to_owned());
        }
    }
    found
}

/// Formats the `Set-Cookie` header value with `HttpOnly; SameSite=Strict; Path=/; Max-Age=<secs>` (Decisions D25 & D38).
pub fn format_session_set_cookie(session_id: &SecretToken, max_age_secs: u64) -> String {
    format!(
        "{SESSION_COOKIE_NAME}={}; HttpOnly; SameSite=Strict; Path=/; Max-Age={max_age_secs}",
        session_id.expose_secret()
    )
}

/// Formats a `Set-Cookie` header that clears an expired or revoked `speedia_session` cookie (SPD-06).
pub fn format_clear_session_set_cookie() -> &'static str {
    "speedia_session=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0"
}

/// Applies strict security headers (and ZERO CORS headers) to every web panel response (Decisions D26 & D28).
pub fn apply_security_headers(mut builder: http::response::Builder) -> http::response::Builder {
    if let Some(headers) = builder.headers_mut() {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        headers.insert(
            HeaderName::from_static("x-content-type-options"),
            HeaderValue::from_static("nosniff"),
        );
        headers.insert(
            HeaderName::from_static("x-frame-options"),
            HeaderValue::from_static("DENY"),
        );
        headers.insert(
            HeaderName::from_static("referrer-policy"),
            HeaderValue::from_static("no-referrer"),
        );
        headers.insert(
            HeaderName::from_static("content-security-policy"),
            HeaderValue::from_static(WEB_PANEL_CSP),
        );
    }
    builder
}

/// Sliding-window failed-authentication tracker enforcing Decision D27 lockout (5 failures/min).
#[derive(Debug)]
pub struct AuthRateLimiter {
    max_failures: usize,
    window: Duration,
    lockout_duration: Duration,
    failures: VecDeque<Instant>,
    locked_until: Option<Instant>,
}

impl AuthRateLimiter {
    pub fn new(max_failures: usize, window: Duration, lockout_duration: Duration) -> Self {
        Self {
            max_failures: max_failures.max(1),
            window,
            lockout_duration,
            failures: VecDeque::new(),
            locked_until: None,
        }
    }

    /// Clears all recorded failures and any active lockout (Decision D39: called on token rotation).
    pub fn reset(&mut self) {
        self.failures.clear();
        self.locked_until = None;
    }

    /// Returns `Some(retry_after_secs)` if authentication is currently locked out.
    pub fn lockout_remaining_secs(&mut self, now: Instant) -> Option<u64> {
        let until = self.locked_until?;
        if now >= until {
            self.locked_until = None;
            self.failures.clear();
            return None;
        }
        let rem = until.saturating_duration_since(now).as_secs().max(1);
        Some(rem)
    }

    /// Records a failed authentication attempt; returns `Some(retry_after_secs)` if lockout triggers.
    pub fn record_failure(&mut self, now: Instant) -> Option<u64> {
        if let Some(rem) = self.lockout_remaining_secs(now) {
            return Some(rem);
        }
        while let Some(&front) = self.failures.front() {
            if now.saturating_duration_since(front) >= self.window {
                self.failures.pop_front();
            } else {
                break;
            }
        }
        self.failures.push_back(now);
        if self.failures.len() >= self.max_failures {
            self.locked_until = Some(now + self.lockout_duration);
            self.failures.clear();
            return Some(self.lockout_duration.as_secs().max(1));
        }
        None
    }
}

impl Default for AuthRateLimiter {
    fn default() -> Self {
        Self::new(
            MAX_AUTH_FAILURES_PER_MINUTE,
            AUTH_FAILURE_WINDOW,
            AUTH_LOCKOUT_DURATION,
        )
    }
}

const REDACTED_PATH_PREFIX: &str = "[redacted]";

const UNIX_FS_ROOT_PREFIXES: &[&str] = &[
    "/home/",
    "/Users/",
    "/root/",
    "/tmp/",
    "/var/",
    "/private/",
    "/etc/",
    "/opt/",
    "/usr/",
    "/mnt/",
    "/media/",
    "/Volumes/",
    "/Library/",
    "/Applications/",
    "/System/",
    "/run/",
    "/srv/",
    "/proc/",
    "/sys/",
    "/dev/",
    "/nix/",
    "/snap/",
    "/bin/",
    "/sbin/",
    "/lib/",
    "/lib64/",
    "/data/",
    "/storage/",
    "/workspace/",
    "/runner/",
];

const LOCAL_FILE_EXTENSIONS: &[&str] = &[
    ".gguf",
    ".bin",
    ".exe",
    ".so",
    ".dylib",
    ".dll",
    ".json",
    ".log",
    ".txt",
    ".toml",
    ".yaml",
    ".yml",
    ".sh",
    ".bat",
    ".ps1",
    ".rs",
    ".modelfile",
    ".lock",
    ".tmp",
    ".bak",
    ".safetensors",
    ".mmproj",
    ".part",
    ".ggml",
    ".pt",
    ".pth",
    ".onnx",
    ".conf",
    ".cfg",
    ".ini",
    ".env",
    ".key",
    ".pem",
    ".crt",
    ".db",
    ".sqlite",
    ".zip",
    ".tar",
    ".gz",
];

/// Collects normalized local directory roots (including canonicalized forms where available)
/// that must never be leaked verbatim across the local web panel HTTP boundary (Decisions D21 & D23).
pub fn collect_redaction_roots(paths: &SpeediaPaths) -> Vec<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    let base_dirs = [
        &paths.config_dir,
        &paths.cache_dir,
        &paths.logs_dir,
        &paths.engines_dir,
    ];
    for dir in base_dirs {
        push_root_and_canonical(&mut candidates, dir);
        if let Some(parent) = dir.parent() {
            push_root_and_canonical(&mut candidates, parent);
        }
    }
    push_root_and_canonical(&mut candidates, &std::env::temp_dir());
    for env_key in ["HOME", "USERPROFILE"] {
        if let Some(val) = std::env::var_os(env_key) {
            push_root_and_canonical(&mut candidates, Path::new(&val));
        }
    }
    candidates
}

/// Extends [`collect_redaction_roots`] with user-configured model folders and binary/model parent
/// directories from [`EngineSettings`] (H4-02).
pub fn collect_redaction_roots_with_settings(
    paths: &SpeediaPaths,
    settings: &EngineSettings,
) -> Vec<PathBuf> {
    let mut candidates = collect_redaction_roots(paths);
    for folder in &settings.model_folders {
        push_root_and_canonical(&mut candidates, folder);
    }
    for file_opt in [
        settings.custom_binary_path.as_deref(),
        settings.ollama_binary_path.as_deref(),
        settings.last_model_path.as_deref(),
    ] {
        if let Some(file_path) = file_opt
            && let Some(parent) = file_path.parent()
        {
            push_root_and_canonical(&mut candidates, parent);
        }
    }
    candidates
}

fn push_root_and_canonical(out: &mut Vec<PathBuf>, path: &Path) {
    if !path.as_os_str().is_empty() {
        out.push(path.to_path_buf());
        if let Ok(canon) = std::fs::canonicalize(path) {
            out.push(canon);
        }
    }
}

/// Redacts local filesystem paths from free-form text (engine logs, status notes, warnings)
/// before returning them over the web panel HTTP/SSE boundary (Decisions D21 & D23).
///
/// Preserves filenames as `[redacted]/<basename>` where useful while leaving loopback URLs,
/// HTTP routes (e.g. `POST /v1/chat/completions`), and CLI switches (e.g. `/setactive`) intact.
pub fn redact_local_paths(text: &str, known_roots: &[PathBuf]) -> String {
    if text.is_empty() {
        return String::new();
    }
    let after_roots = replace_known_roots(text, known_roots);
    redact_path_tokens(&after_roots)
}

fn replace_known_roots(text: &str, known_roots: &[PathBuf]) -> String {
    let mut needles: Vec<String> = Vec::new();
    for root in known_roots {
        let raw = root.to_string_lossy();
        let trimmed = raw.trim_end_matches(['/', '\\']);
        if trimmed.len() < 3 {
            continue;
        }
        push_unique(&mut needles, trimmed.to_owned());
        if trimmed.contains('\\') {
            push_unique(&mut needles, trimmed.replace('\\', "/"));
        }
        if trimmed.contains('/') {
            push_unique(&mut needles, trimmed.replace('/', "\\"));
        }
    }
    // Longest roots first so e.g. `/tmp/speedia_123` wins over `/tmp`.
    needles.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));

    let mut current = text.to_owned();
    for needle in &needles {
        current = replace_root_needle(&current, needle);
    }
    current
}

fn push_unique(list: &mut Vec<String>, item: String) {
    if !list.iter().any(|existing| existing == &item) {
        list.push(item);
    }
}

fn replace_root_needle(text: &str, needle: &str) -> String {
    let needle_len = needle.len();
    if needle_len == 0 || text.len() < needle_len {
        return text.to_owned();
    }
    let case_insensitive = cfg!(windows) || starts_with_windows_drive(needle);
    let mut out = String::with_capacity(text.len());
    let mut i = 0;

    while i < text.len() {
        let end = i + needle_len;
        let matched = if end <= text.len() && text.is_char_boundary(end) {
            let slice = &text[i..end];
            let eq = if case_insensitive {
                slice.eq_ignore_ascii_case(needle)
            } else {
                slice == needle
            };
            eq && is_root_prev_boundary(&text[..i])
                && is_root_next_boundary(&text[end..])
                && !is_inside_file_url(&text[..i])
        } else {
            false
        };

        if matched {
            out.push_str(REDACTED_PATH_PREFIX);
            i = end;
        } else if let Some(ch) = text[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn is_inside_file_url(prefix: &str) -> bool {
    let token_start = prefix
        .rfind(|ch: char| {
            matches!(
                ch,
                ' ' | '\t'
                    | '\r'
                    | '\n'
                    | '\''
                    | '"'
                    | '`'
                    | '='
                    | '('
                    | '['
                    | '{'
                    | '<'
                    | ','
                    | ';'
            )
        })
        .map_or(0, |idx| {
            prefix[idx..]
                .chars()
                .next()
                .map_or(idx, |c| idx + c.len_utf8())
        });
    starts_with_file_url(&prefix[token_start..])
}

fn is_root_prev_boundary(prefix: &str) -> bool {
    match prefix.chars().next_back() {
        None => true,
        Some(ch) => matches!(
            ch,
            ' ' | '\t'
                | '\r'
                | '\n'
                | '\''
                | '"'
                | '`'
                | '='
                | '('
                | '['
                | '{'
                | '<'
                | ','
                | ';'
                | ':'
        ),
    }
}

fn is_root_next_boundary(suffix: &str) -> bool {
    match suffix.chars().next() {
        None => true,
        Some(ch) => matches!(
            ch,
            '/' | '\\'
                | ' '
                | '\t'
                | '\r'
                | '\n'
                | '\''
                | '"'
                | '`'
                | ')'
                | ']'
                | '}'
                | '>'
                | ','
                | ';'
                | ':'
                | '.'
        ),
    }
}

fn redact_path_tokens(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut i = 0;

    while i < text.len() {
        let Some(ch) = text[i..].chars().next() else {
            break;
        };

        // Handle quoted paths (including backticks and shell-escaped single quotes).
        if matches!(ch, '"' | '\'' | '`') {
            let inner_start = i + ch.len_utf8();
            if let Some(rel_close) = find_quote_on_same_line(&text[inner_start..], ch) {
                let inner = &text[inner_start..inner_start + rel_close];
                let trimmed = trim_trailing_path_punct(inner);
                if is_local_filesystem_path(trimmed) {
                    let suffix = &inner[trimmed.len()..];
                    out.push(ch);
                    out.push_str(&collapse_to_redacted_basename(trimmed));
                    out.push_str(suffix);
                    out.push(ch);
                    i = inner_start + rel_close + ch.len_utf8();
                    continue;
                }
            }
            out.push(ch);
            i = inner_start;
            continue;
        }

        // Handle unquoted path tokens starting at a token boundary.
        if is_token_prev_boundary(&text[..i])
            && !(text[..i].ends_with(':') && text[i..].starts_with("//"))
        {
            let token_end = find_unquoted_path_end(&text[i..]);
            let raw_token = &text[i..i + token_end];
            let token = trim_trailing_path_punct(raw_token);
            if !token.is_empty() && is_local_filesystem_path(token) {
                out.push_str(&collapse_to_redacted_basename(token));
                i += token.len();
                continue;
            }
        }

        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

fn find_quote_on_same_line(rest: &str, quote: char) -> Option<usize> {
    let mut idx = 0;
    while idx < rest.len() {
        let Some(ch) = rest[idx..].chars().next() else {
            break;
        };
        if ch == '\n' || ch == '\r' {
            return None;
        }
        if ch == quote {
            if quote == '\'' {
                let tail = &rest[idx..];
                // POSIX escaped single quote inside single-quoted string: `'\''`
                if tail.starts_with("'\\''") {
                    idx += 4;
                    continue;
                }
                // Windows PowerShell/format_command_line escaped single quote: `''`
                if idx > 0
                    && tail.starts_with("''")
                    && rest[idx + 2..]
                        .chars()
                        .take_while(|&c| c != '\n' && c != '\r')
                        .any(|c| c == '\'')
                {
                    idx += 2;
                    continue;
                }
            }
            return Some(idx);
        }
        idx += ch.len_utf8();
    }
    None
}

fn is_token_prev_boundary(prefix: &str) -> bool {
    match prefix.chars().next_back() {
        None => true,
        Some(ch) => matches!(
            ch,
            ' ' | '\t'
                | '\r'
                | '\n'
                | '\''
                | '"'
                | '`'
                | '='
                | '('
                | '['
                | '{'
                | '<'
                | ','
                | ';'
                | ':'
        ),
    }
}

fn find_unquoted_token_end(rest: &str) -> usize {
    let start = if rest.starts_with(REDACTED_PATH_PREFIX) {
        REDACTED_PATH_PREFIX.len()
    } else {
        0
    };
    for (rel_idx, ch) in rest[start..].char_indices() {
        if matches!(
            ch,
            ' ' | '\t' | '\r' | '\n' | '\'' | '"' | '`' | ')' | ']' | '}' | '>' | ',' | ';'
        ) {
            return start + rel_idx;
        }
    }
    rest.len()
}

fn trim_trailing_path_punct(s: &str) -> &str {
    s.trim_end_matches(['.', ',', ':', ';', '!', '?'])
}

fn has_known_file_extension(s: &str) -> bool {
    let lower_tail = s
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    LOCAL_FILE_EXTENSIONS
        .iter()
        .any(|ext| lower_tail.ends_with(ext))
}

fn find_unquoted_path_end(rest: &str) -> usize {
    let first_end = find_unquoted_token_end(rest);
    let first_trimmed = trim_trailing_path_punct(&rest[..first_end]);
    if !starts_local_path_prefix(first_trimmed) {
        return first_end;
    }

    let mut best_end = first_end;
    let mut cursor = first_end;
    let max_lookahead_words = 12usize;
    for _ in 0..max_lookahead_words {
        if cursor >= rest.len() || rest.as_bytes()[cursor] != b' ' {
            break;
        }
        let next_start = cursor + 1;
        if next_start >= rest.len() {
            break;
        }
        let word_rel_end = find_unquoted_token_end(&rest[next_start..]);
        if word_rel_end == 0 {
            break;
        }
        let word_end = next_start + word_rel_end;
        let word = &rest[next_start..word_end];
        if word.starts_with('-') || word.starts_with("http://") || word.starts_with("https://") {
            break;
        }
        let trimmed_word = trim_trailing_path_punct(word);
        if trimmed_word.contains(['/', '\\']) || has_known_file_extension(trimmed_word) {
            best_end = word_end;
        }
        cursor = word_end;
    }
    best_end
}

fn starts_with_file_url(s: &str) -> bool {
    s.as_bytes()
        .get(..7)
        .is_some_and(|head| head.eq_ignore_ascii_case(b"file://"))
}

fn starts_with_windows_drive(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
}

fn is_windows_unc_path(s: &str) -> bool {
    if let Some(rest) = s.strip_prefix("\\\\") {
        return !rest.is_empty() && rest.contains('\\');
    }
    if let Some(rest) = s.strip_prefix("//") {
        return !rest.starts_with('/') && !rest.is_empty() && rest.contains('/');
    }
    false
}

fn starts_with_unix_root_prefix(s: &str) -> bool {
    let bytes = s.as_bytes();
    UNIX_FS_ROOT_PREFIXES.iter().any(|prefix| {
        bytes
            .get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix.as_bytes()))
    })
}

fn starts_with_relative_prefix(s: &str) -> bool {
    s.starts_with("./")
        || s.starts_with(".\\")
        || s.starts_with("../")
        || s.starts_with("..\\")
        || s.starts_with("~/")
        || s.starts_with("~\\")
}

fn starts_local_path_prefix(s: &str) -> bool {
    starts_with_file_url(s)
        || s.starts_with("[redacted]/")
        || s.starts_with("[redacted]\\")
        || starts_with_windows_drive(s)
        || is_windows_unc_path(s)
        || starts_with_relative_prefix(s)
        || starts_with_unix_root_prefix(s)
}

fn is_local_filesystem_path(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    if starts_with_file_url(s) {
        return s.len() > 7;
    }
    if s.contains("://") {
        return false;
    }
    if s.starts_with("[redacted]/") || s.starts_with("[redacted]\\") {
        return true;
    }
    if starts_with_windows_drive(s) || is_windows_unc_path(s) {
        return true;
    }
    if starts_with_relative_prefix(s) {
        return s.len() > 2;
    }
    if s.starts_with('/') && !s.starts_with("//") {
        // Must have at least two slashes (so `/setactive` or `/health` are never touched).
        if !s[1..].contains('/') {
            return false;
        }
        if starts_with_unix_root_prefix(s) {
            return true;
        }
        if s.contains("/../") || s.ends_with("/..") {
            return true;
        }
        if has_known_file_extension(s) {
            return true;
        }
    }
    // Backslash-separated relative paths (e.g. `subcarpeta\privado\a.gguf`).
    if s.contains('\\') && !s.starts_with('\\') {
        let mut parts = s.split('\\').filter(|p| !p.is_empty());
        let first = parts.next();
        let second = parts.next();
        if first.is_some()
            && second.is_some()
            && (parts.next().is_some() || has_known_file_extension(s))
        {
            return true;
        }
    }
    false
}

fn collapse_to_redacted_basename(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    let last = trimmed.rsplit(['/', '\\']).next().unwrap_or_default();
    if last.is_empty()
        || last == "."
        || last == ".."
        || last == REDACTED_PATH_PREFIX
        || (last.len() == 2
            && last.as_bytes()[0].is_ascii_alphabetic()
            && last.as_bytes()[1] == b':')
    {
        REDACTED_PATH_PREFIX.to_owned()
    } else {
        format!("{REDACTED_PATH_PREFIX}/{last}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_local_paths_strips_unix_windows_unc_and_known_roots_without_mangling_urls() {
        let roots = vec![
            PathBuf::from("/tmp/speedia_web_panel_live_flow_5582_4"),
            PathBuf::from(r"C:\Users\Alice Smith\AppData\Local\Temp\speedia_123"),
        ];

        let linux_line = "Started llama-server (PID 5653): /tmp/speedia_web_panel_live_flow_5582_4/bin/llama-server -m /home/runner/work/SpeedIA/src-tauri/../tests/fixtures/gemma_sliding_q8_0.gguf --host 127.0.0.1 --port 37749";
        let redacted_linux = redact_local_paths(linux_line, &roots);
        assert_eq!(
            redacted_linux,
            "Started llama-server (PID 5653): [redacted]/llama-server -m [redacted]/gemma_sliding_q8_0.gguf --host 127.0.0.1 --port 37749"
        );

        let macos_line = "srv load_model: loading model '/Users/runner/work/SpeedIA/src-tauri/../tests/fixtures/gemma_sliding_q8_0.gguf'";
        assert_eq!(
            redact_local_paths(macos_line, &roots),
            "srv load_model: loading model '[redacted]/gemma_sliding_q8_0.gguf'"
        );

        let win_quoted = r#"Started llama-server (PID 99): "C:\Program Files\llama.cpp\llama-server.exe" -m "C:\Users\Alice Smith\Models\my model.gguf""#;
        assert_eq!(
            redact_local_paths(win_quoted, &roots),
            r#"Started llama-server (PID 99): "[redacted]/llama-server.exe" -m "[redacted]/my model.gguf""#
        );

        let win_unquoted_space =
            r"Log file: C:\Users\Alice Smith\AppData\Local\Temp\speedia_123\logs\engine.log";
        let redacted_win_space = redact_local_paths(win_unquoted_space, &roots);
        assert!(!redacted_win_space.contains("Alice Smith"));
        assert!(!redacted_win_space.contains("speedia_123"));
        assert_eq!(redacted_win_space, "Log file: [redacted]/engine.log");

        let unc_line = r"Rejected \\fileserver\models\secret.gguf for safety";
        assert_eq!(
            redact_local_paths(unc_line, &roots),
            "Rejected [redacted]/secret.gguf for safety"
        );

        let untouched = "Engine healthy at http://127.0.0.1:37749; POST /v1/chat/completions; run powercfg /setactive 8c5e7fda-e8bf";
        assert_eq!(redact_local_paths(untouched, &roots), untouched);
    }

    #[test]
    fn redact_local_paths_is_utf8_safe_and_handles_bare_root_and_env_assignments() {
        let roots = vec![PathBuf::from("/custom_mount/velocidad_datos")];
        let line = "Español: OLLAMA_MODELS=/custom_mount/velocidad_datos/modelos raíz=/custom_mount/velocidad_datos";
        let out = redact_local_paths(line, &roots);
        assert!(!out.contains("velocidad_datos"));
        assert_eq!(
            out,
            "Español: OLLAMA_MODELS=[redacted]/modelos raíz=[redacted]"
        );
    }

    #[test]
    fn h4_02_redact_local_paths_table_covers_all_bypasses() {
        let roots = vec![PathBuf::from(r"C:\Users\Alice")];
        let cases: &[(&str, &str)] = &[
            // file:// URLs
            (
                "Error opening file:///C:/Users/Alice/secret.gguf",
                "Error opening [redacted]/secret.gguf",
            ),
            (
                "Error opening file:///home/alice/secret.gguf",
                "Error opening [redacted]/secret.gguf",
            ),
            (
                "Error opening FILE://localhost/Users/Alice/models/m.gguf",
                "Error opening [redacted]/m.gguf",
            ),
            (
                "Error opening file://server/share/private/m.gguf",
                "Error opening [redacted]/m.gguf",
            ),
            // Forward-slash UNC
            (
                "Rejected //fileserver/private/model.gguf",
                "Rejected [redacted]/model.gguf",
            ),
            // Unquoted paths with spaces (Windows, redacted root, Unix)
            (
                r"Loading C:\Program Files\Acme\llama-server.exe now",
                "Loading [redacted]/llama-server.exe now",
            ),
            (
                r"Failed C:\Users\Alice\My Models\Private Client\m.gguf",
                "Failed [redacted]/m.gguf",
            ),
            (
                "loading /Volumes/External Drive/Private/m.gguf",
                "loading [redacted]/m.gguf",
            ),
            // Case-insensitive macOS prefixes
            (
                "loading /users/alice/models/m.gguf",
                "loading [redacted]/m.gguf",
            ),
            (
                "loading /volumes/usb/models/m.gguf",
                "loading [redacted]/m.gguf",
            ),
            // Extra extensions and trailing punctuation
            (
                "quarantined /custom/dir/engine.json.bak",
                "quarantined [redacted]/engine.json.bak",
            ),
            (
                "loaded /custom/dir/model.safetensors",
                "loaded [redacted]/model.safetensors",
            ),
            (
                "loaded /custom/dir/mmproj.mmproj",
                "loaded [redacted]/mmproj.mmproj",
            ),
            (
                "downloading /custom/dir/archive.part",
                "downloading [redacted]/archive.part",
            ),
            (
                "missing /custom/dir/model.gguf.",
                "missing [redacted]/model.gguf.",
            ),
            // Relative & home-relative paths
            ("load ./privado/model.gguf", "load [redacted]/model.gguf"),
            ("load ../secret_project/a.gguf", "load [redacted]/a.gguf"),
            ("load ~/Models/secret.gguf", "load [redacted]/secret.gguf"),
            (r"load subcarpeta\privado\a.gguf", "load [redacted]/a.gguf"),
            // Escaped single quotes from format_command_line (`''` and `'\''`)
            (
                r"cmd: 'D:\My Models\Bob''s Model\a.gguf'",
                "cmd: '[redacted]/a.gguf'",
            ),
            (
                r"cmd: '/home/bob/Bob'\''s Model/a.gguf'",
                "cmd: '[redacted]/a.gguf'",
            ),
            // Backticks
            (
                r"Error in `C:\Users\Alice\secret.gguf`",
                "Error in `[redacted]/secret.gguf`",
            ),
            // Preserved non-path text, URLs, routes, and CLI switches
            (
                "Engine healthy at http://127.0.0.1:8080/health; POST /v1/chat/completions; /setactive",
                "Engine healthy at http://127.0.0.1:8080/health; POST /v1/chat/completions; /setactive",
            ),
        ];

        for &(input, expected) in cases {
            let actual = redact_local_paths(input, &roots);
            assert_eq!(actual, expected, "input: {input}");
        }
    }

    #[test]
    fn h4_03_validate_json_content_type_rejects_missing_wrong_and_duplicates() {
        let mut h = HeaderMap::new();
        assert!(validate_json_content_type(&h).is_err());

        h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"));
        assert!(validate_json_content_type(&h).is_err());

        h.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/x-www-form-urlencoded"),
        );
        assert!(validate_json_content_type(&h).is_err());

        h.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json; charset=utf-8"),
        );
        assert!(validate_json_content_type(&h).is_ok());

        h.append(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"));
        assert!(
            validate_json_content_type(&h).is_err(),
            "duplicate Content-Type headers must be rejected"
        );
    }
}
