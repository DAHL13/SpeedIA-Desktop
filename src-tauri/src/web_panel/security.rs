//! Cryptographic token, constant-time validation, CSRF/DNS-rebinding guards,
//! strict security headers, and auth rate limiting for the local web panel (Decisions D24–D28).

use std::collections::VecDeque;
use std::fmt;
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use http::header::{self, HeaderMap, HeaderName, HeaderValue};
use sha2::{Digest, Sha256};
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
    if host_str != expected {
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
    if origin_str != expected_origin {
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

/// Validates that `Content-Type`, when a body is present, is `application/json`.
pub fn validate_json_content_type(headers: &HeaderMap) -> Result<(), &'static str> {
    let Some(val) = headers.get(header::CONTENT_TYPE) else {
        return Err("missing Content-Type header");
    };
    let Ok(raw) = val.to_str() else {
        return Err("invalid Content-Type header");
    };
    let media_type = raw.split(';').next().map(str::trim).unwrap_or("");
    if !media_type.eq_ignore_ascii_case("application/json") {
        return Err("Content-Type must be application/json");
    }
    Ok(())
}

/// Extracts the single `speedia_session` cookie value from `Cookie` headers.
/// Returns `None` if absent, malformed, or duplicated.
pub fn extract_session_cookie(headers: &HeaderMap) -> Option<String> {
    let mut found: Option<String> = None;
    for header_val in headers.get_all(header::COOKIE) {
        let Ok(cookie_str) = header_val.to_str() else {
            return None;
        };
        for pair in cookie_str.split(';') {
            let trimmed = pair.trim();
            let Some((name, value)) = trimmed.split_once('=') else {
                continue;
            };
            if name.trim() == SESSION_COOKIE_NAME {
                let v = value.trim();
                if v.is_empty() || v.len() > 128 || found.is_some() {
                    return None;
                }
                found = Some(v.to_owned());
            }
        }
    }
    found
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

/// Formats the `Set-Cookie` header value with `HttpOnly; SameSite=Strict; Path=/` (Decision D25).
pub fn format_session_set_cookie(session_id: &SecretToken) -> String {
    format!(
        "{SESSION_COOKIE_NAME}={}; HttpOnly; SameSite=Strict; Path=/",
        session_id.expose_secret()
    )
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
