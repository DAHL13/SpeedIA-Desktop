//! Real HTTP client security, abuse, and functional integration tests for the local web panel
//! (Stage 7, Decisions D21–D29, Section 3.5).

use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use speedia_app_lib::web_panel::security::{SecretToken, WEB_PANEL_CSP};
use speedia_app_lib::web_panel::server::WebPanelConfig;
use speedia_app_lib::{AppEngineState, add_model_folder_for_state, configure_web_panel_for_state};
use speedia_engine::{
    EngineKind, EngineSettings, EngineStatus, LifecycleOptions, SpeediaPaths, ollama_exe_name,
    save_settings, server_exe_name,
};

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

fn make_test_state(name: &str) -> (PathBuf, AppEngineState) {
    let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!(
        "speedia_web_panel_{name}_{}_{seq}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root);
    paths.ensure_dirs().expect("ensure dirs");
    let platform = Arc::new(speedia_platform::MockPlatform::windows_with_high_performance());
    let state = AppEngineState::with_platform(paths, platform);
    (root, state)
}

#[derive(Debug)]
struct RawHttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl RawHttpResponse {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    fn has_any_cors_header(&self) -> bool {
        self.headers
            .iter()
            .any(|(k, _)| k.to_ascii_lowercase().starts_with("access-control-"))
    }
}

fn send_raw_http(port: u16, raw_request: &str) -> std::io::Result<RawHttpResponse> {
    let mut stream = TcpStream::connect(("127.0.0.1", port))?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    stream.write_all(raw_request.as_bytes())?;
    stream.flush()?;
    let mut buf = Vec::new();
    let _ = stream.read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf).into_owned();
    let (head, body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::UnexpectedEof, text.clone()))?;
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let mut headers = Vec::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.push((k.trim().to_owned(), v.trim().to_owned()));
        }
    }
    Ok(RawHttpResponse {
        status,
        headers,
        body: body.to_owned(),
    })
}

fn extract_token_from_url(url: &str) -> String {
    url.split("?t=")
        .nth(1)
        .expect("url must contain ?t=")
        .to_owned()
}

fn login_and_get_session(port: u16, token: &str) -> (String, String) {
    let handshake = send_raw_http(
        port,
        &format!("GET /?t={token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
    )
    .expect("handshake request");
    assert_eq!(
        handshake.status, 302,
        "expected 302 redirect: {handshake:?}"
    );
    assert_eq!(handshake.header("location"), Some("/"));
    assert_eq!(handshake.header("cache-control"), Some("no-store"));
    assert!(!handshake.has_any_cors_header());
    let set_cookie = handshake
        .header("set-cookie")
        .expect("Set-Cookie header must be present");
    assert!(set_cookie.contains("HttpOnly"));
    assert!(set_cookie.contains("SameSite=Strict"));
    assert!(set_cookie.contains("Path=/"));
    let cookie_pair = set_cookie
        .split(';')
        .next()
        .expect("cookie pair")
        .trim()
        .to_owned();

    let sess_resp = send_raw_http(
        port,
        &format!(
            "GET /api/session HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie_pair}\r\nConnection: close\r\n\r\n"
        ),
    )
    .expect("session request");
    assert_eq!(sess_resp.status, 200, "session failed: {sess_resp:?}");
    let parsed: serde_json::Value =
        serde_json::from_str(&sess_resp.body).expect("parse session json");
    assert_eq!(parsed["mode"], "web");
    let csrf = parsed["csrf_token"]
        .as_str()
        .expect("csrf_token")
        .to_owned();
    assert_eq!(csrf.len(), 64);
    (cookie_pair, csrf)
}

#[test]
fn refuses_non_loopback_bind_hosts_and_never_persists_or_logs_token() {
    let (root, state) = make_test_state("bind_and_secret");
    // Disabled by default (Decision D29).
    let initial = state.web_panel.snapshot();
    assert!(!initial.enabled);
    assert!(!initial.running);
    assert!(initial.url_with_token.is_none());

    // Any bind host other than exact 127.0.0.1 is rejected (Decision D24).
    for bad_host in [
        "0.0.0.0",
        "localhost",
        "::1",
        "[::1]",
        "127.0.0.2",
        "",
        "127.0.0.1 ",
    ] {
        let cfg = WebPanelConfig {
            bind_host: bad_host.to_owned(),
            ..WebPanelConfig::default()
        };
        let err = state
            .web_panel
            .start_with_config(state.clone(), cfg)
            .expect_err(&format!("must refuse bind host '{bad_host}'"));
        assert!(err.contains("127.0.0.1"), "unexpected error: {err}");
    }

    // Enable via configuration helper -> persists enabled/port ONLY, never token.
    let active = configure_web_panel_for_state(&state, true, None).expect("start web panel");
    assert!(active.running);
    let url = active.url_with_token.as_deref().expect("url with token");
    let token = extract_token_from_url(url);
    assert_eq!(token.len(), 64);

    // Debug output of snapshot and SecretToken must redact the secret.
    let debug_snap = format!("{active:?}");
    assert!(!debug_snap.contains(&token), "Debug leaked token!");
    let sec = SecretToken::generate().expect("gen secret");
    let raw_sec = sec.expose_secret().to_owned();
    assert_eq!(format!("{sec:?}"), "[REDACTED]");
    assert_eq!(format!("{sec}"), "[REDACTED]");
    assert!(!format!("{sec:?}").contains(&raw_sec));

    // engine.json on disk must persist enabled=true, port=null, and NEVER the token.
    let settings_raw =
        std::fs::read_to_string(state.paths.engine_settings_path()).expect("read engine.json");
    assert!(settings_raw.contains("\"web_panel_enabled\": true"));
    assert!(
        !settings_raw.contains(&token),
        "token must NEVER be persisted to engine.json"
    );

    // Stopping stops the server and frees the port.
    let port = active.active_port.expect("active port");
    let stopped = configure_web_panel_for_state(&state, false, None).expect("stop web panel");
    assert!(!stopped.running);
    assert!(!stopped.enabled);
    assert!(
        TcpStream::connect(("127.0.0.1", port)).is_err(),
        "port {port} must be closed after disabling web panel"
    );

    state.telemetry.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn auth_cookie_rotation_and_rate_limit_lockout_are_enforced() {
    let (root, state) = make_test_state("auth_and_rotation");
    let cfg = WebPanelConfig {
        auth_max_failures: 5,
        auth_window: Duration::from_secs(60),
        auth_lockout: Duration::from_secs(60),
        ..WebPanelConfig::default()
    };
    let snap = state
        .web_panel
        .start_with_config(state.clone(), cfg)
        .expect("start panel");
    let port = snap.active_port.expect("port");
    let token1 = extract_token_from_url(snap.url_with_token.as_deref().expect("url"));

    // Missing cookie and invalid cookie on API routes return 401 without leaking token.
    let no_cookie = send_raw_http(
        port,
        &format!("GET /api/status HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
    )
    .expect("no cookie");
    assert_eq!(no_cookie.status, 401);
    assert!(!no_cookie.body.contains(&token1));

    let bad_cookie = send_raw_http(
        port,
        &format!(
            "GET /api/status HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: speedia_session=deadbeef\r\nConnection: close\r\n\r\n"
        ),
    )
    .expect("bad cookie");
    assert_eq!(bad_cookie.status, 401);
    assert!(!bad_cookie.body.contains(&token1));

    // Valid handshake establishes session cookie and allows GET / + GET /api/status.
    let (cookie1, _csrf1) = login_and_get_session(port, &token1);
    let ok_index = send_raw_http(
        port,
        &format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie1}\r\nConnection: close\r\n\r\n"),
    )
    .expect("get /");
    assert_eq!(ok_index.status, 200);
    assert_eq!(
        ok_index.header("content-security-policy"),
        Some(WEB_PANEL_CSP)
    );
    assert_eq!(ok_index.header("cache-control"), Some("no-store"));
    assert_eq!(ok_index.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(ok_index.header("x-frame-options"), Some("DENY"));
    assert!(!ok_index.has_any_cors_header());

    // Rotating the token invalidates old session cookie AND old access token immediately.
    let rotated = state.web_panel.rotate_token().expect("rotate token");
    let token2 = extract_token_from_url(rotated.url_with_token.as_deref().expect("url2"));
    assert_ne!(token1, token2);

    let after_rot_cookie = send_raw_http(
        port,
        &format!(
            "GET /api/status HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie1}\r\nConnection: close\r\n\r\n"
        ),
    )
    .expect("old cookie after rotation");
    assert_eq!(after_rot_cookie.status, 401);

    let after_rot_token = send_raw_http(
        port,
        &format!(
            "GET /?t={token1} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        ),
    )
    .expect("old token after rotation");
    assert_eq!(after_rot_token.status, 401);

    // 5 explicit failed token handshake attempts within 1 minute trigger 429 lockout (SPD-06:
    // invalid cookies are tracked in a separate limiter so stale cookies cannot block new links).
    // after_rot_token above was handshake failure #1.
    for i in 0..3 {
        let bad = send_raw_http(
            port,
            &format!(
                "GET /?t=invalid{i:04} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
            ),
        )
        .expect("bad token attempt");
        assert_eq!(bad.status, 401);
    }
    let fifth_fail = send_raw_http(
        port,
        &format!(
            "GET /?t=invalid9999 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        ),
    )
    .expect("fifth failure triggers lockout");
    assert_eq!(fifth_fail.status, 429);
    assert!(fifth_fail.header("retry-after").is_some());

    let locked_valid = send_raw_http(
        port,
        &format!(
            "GET /?t={token2} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        ),
    )
    .expect("valid token blocked during lockout");
    assert_eq!(locked_valid.status, 429);

    state.web_panel.stop();
    state.telemetry.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn dns_rebinding_csrf_origin_closed_routes_methods_and_path_traversal_are_rejected() {
    let (root, state) = make_test_state("csrf_and_routes");
    let snap = state
        .web_panel
        .start(state.clone(), None)
        .expect("start panel");
    let port = snap.active_port.expect("port");
    let token = extract_token_from_url(snap.url_with_token.as_deref().expect("url"));
    let (cookie, csrf) = login_and_get_session(port, &token);

    // 1. DNS rebinding: any Host != 127.0.0.1:<port> returns 403 immediately.
    for bad_host in [
        format!("evil.example:{port}"),
        format!("localhost:{port}"),
        format!("[::1]:{port}"),
        "127.0.0.1".to_owned(),
        "127.0.0.1:1".to_owned(),
    ] {
        let resp = send_raw_http(
            port,
            &format!(
                "GET /api/status HTTP/1.1\r\nHost: {bad_host}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n"
            ),
        )
        .expect("bad host request");
        assert_eq!(
            resp.status, 403,
            "Host '{bad_host}' must be rejected with 403"
        );
        assert!(!resp.has_any_cors_header());
    }

    // 2. CSRF protections on POST: missing/bad Origin, missing/bad X-SpeedIA-CSRF, cross-site Sec-Fetch-Site.
    let csrf_cases: &[(&str, &str)] = &[
        (
            "missing Origin",
            &format!(
                "X-SpeedIA-CSRF: {csrf}\r\nContent-Type: application/json\r\nContent-Length: 2\r\n"
            ),
        ),
        (
            "foreign Origin",
            &format!(
                "Origin: http://evil.example\r\nX-SpeedIA-CSRF: {csrf}\r\nContent-Type: application/json\r\nContent-Length: 2\r\n"
            ),
        ),
        (
            "localhost Origin",
            &format!(
                "Origin: http://localhost:{port}\r\nX-SpeedIA-CSRF: {csrf}\r\nContent-Type: application/json\r\nContent-Length: 2\r\n"
            ),
        ),
        (
            "missing CSRF header",
            &format!(
                "Origin: http://127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: 2\r\n"
            ),
        ),
        (
            "wrong CSRF header",
            &format!(
                "Origin: http://127.0.0.1:{port}\r\nX-SpeedIA-CSRF: 0000000000000000000000000000000000000000000000000000000000000000\r\nContent-Type: application/json\r\nContent-Length: 2\r\n"
            ),
        ),
        (
            "cross-site Sec-Fetch-Site",
            &format!(
                "Origin: http://127.0.0.1:{port}\r\nX-SpeedIA-CSRF: {csrf}\r\nSec-Fetch-Site: cross-site\r\nContent-Type: application/json\r\nContent-Length: 2\r\n"
            ),
        ),
    ];
    for (label, extra_headers) in csrf_cases {
        let resp = send_raw_http(
            port,
            &format!(
                "POST /api/engine/stop HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\n{extra_headers}Connection: close\r\n\r\n{{}}"
            ),
        )
        .expect("csrf test request");
        assert_eq!(
            resp.status, 403,
            "CSRF case '{label}' must return 403: {resp:?}"
        );
        assert!(!resp.has_any_cors_header());
    }

    // 3. Disallowed D22 routes return 404 (even with valid cookie + CSRF).
    for (method, path) in [
        ("POST", "/api/download"),
        ("POST", "/api/engine/download"),
        ("POST", "/api/engine/accept"),
        ("POST", "/api/folders/add"),
        ("POST", "/api/profiles/export"),
        ("POST", "/api/profiles/import"),
        ("POST", "/api/profiles/save"),
        ("POST", "/api/profiles/delete"),
        ("POST", "/api/safety/update"),
        ("POST", "/api/tuner/start"),
        ("POST", "/api/tuner/cancel"),
        ("POST", "/api/cache/clear"),
        ("GET", "/api/settings"),
        ("GET", "/api/hardware/raw"),
    ] {
        let extra = if method == "POST" {
            format!(
                "Origin: http://127.0.0.1:{port}\r\nX-SpeedIA-CSRF: {csrf}\r\nSec-Fetch-Site: same-origin\r\nContent-Type: application/json\r\nContent-Length: 2\r\n"
            )
        } else {
            String::new()
        };
        let body = if method == "POST" { "{}" } else { "" };
        let resp = send_raw_http(
            port,
            &format!(
                "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\n{extra}Connection: close\r\n\r\n{body}"
            ),
        )
        .expect("disallowed route request");
        assert_eq!(resp.status, 404, "{method} {path} must return 404");
    }

    // 4. Disallowed HTTP methods on valid routes return 405 (and NO CORS headers).
    for (method, path) in [
        ("POST", "/api/status"),
        ("DELETE", "/api/models"),
        ("PUT", "/api/profiles"),
        ("OPTIONS", "/api/status"),
        ("GET", "/api/engine/start"),
        ("GET", "/api/engine/stop"),
    ] {
        let extra = if method != "GET" {
            format!(
                "Origin: http://127.0.0.1:{port}\r\nX-SpeedIA-CSRF: {csrf}\r\nSec-Fetch-Site: same-origin\r\nContent-Length: 0\r\n"
            )
        } else {
            String::new()
        };
        let resp = send_raw_http(
            port,
            &format!(
                "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\n{extra}Connection: close\r\n\r\n"
            ),
        )
        .expect("wrong method request");
        assert_eq!(
            resp.status, 405,
            "{method} {path} must return 405: {resp:?}"
        );
        assert!(!resp.has_any_cors_header());
    }

    // 5. Passing file paths or unknown fields to POST /api/engine/start is rejected with 400.
    for bad_json in [
        r#"{"model_id":"C:\\models\\demo.gguf","profile_id":"builtin:fast"}"#,
        r#"{"model_id":"../secret.gguf","profile_id":"p_0123456789abcdef01234567"}"#,
        r#"{"model_id":"m_0123456789abcdef01234567","profile_id":"p_0123456789abcdef01234567","binary_path":"cmd.exe"}"#,
    ] {
        let resp = send_raw_http(
            port,
            &format!(
                "POST /api/engine/start HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nOrigin: http://127.0.0.1:{port}\r\nX-SpeedIA-CSRF: {csrf}\r\nSec-Fetch-Site: same-origin\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{bad_json}",
                bad_json.len()
            ),
        )
        .expect("bad start payload");
        assert_eq!(
            resp.status, 400,
            "bad payload '{bad_json}' must return 400: {resp:?}"
        );
    }

    // 6. Static asset path traversal attempts (.., percent-encoded, backslashes) return 404.
    for traversal in [
        "/../Cargo.toml",
        "/..%2fCargo.toml",
        "/%2e%2e/Cargo.toml",
        "/assets/../../src-tauri/Cargo.toml",
        "/assets/%2e%2e%5cCargo.toml",
        "/..\\windows\\win.ini",
    ] {
        let resp = send_raw_http(
            port,
            &format!(
                "GET {traversal} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n"
            ),
        )
        .expect("traversal request");
        assert_eq!(resp.status, 404, "traversal '{traversal}' must return 404");
    }

    state.web_panel.stop();
    state.telemetry.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn abuse_limits_enforce_body_size_header_size_slow_clients_and_max_connections() {
    let (root, state) = make_test_state("abuse_limits");
    let cfg = WebPanelConfig {
        header_read_timeout: Duration::from_millis(250),
        body_read_timeout: Duration::from_millis(250),
        write_timeout: Duration::from_millis(500),
        max_concurrent_connections: 8,
        ..WebPanelConfig::default()
    };
    let snap = state
        .web_panel
        .start_with_config(state.clone(), cfg)
        .expect("start panel");
    let port = snap.active_port.expect("port");
    let token = extract_token_from_url(snap.url_with_token.as_deref().expect("url"));
    let (cookie, csrf) = login_and_get_session(port, &token);

    // 1. Oversized POST body (> 16 KiB) rejected with 413 Payload Too Large.
    let big_body = "x".repeat(20 * 1024);
    let oversized_resp = send_raw_http(
        port,
        &format!(
            "POST /api/engine/start HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nOrigin: http://127.0.0.1:{port}\r\nX-SpeedIA-CSRF: {csrf}\r\nSec-Fetch-Site: same-origin\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{big_body}",
            big_body.len()
        ),
    )
    .expect("oversized body");
    assert_eq!(oversized_resp.status, 413);

    // 2. Oversized HTTP headers (> 8 KiB) rejected by hyper (431 or connection closed).
    let huge_header = "a".repeat(10 * 1024);
    let huge_hdr_res = send_raw_http(
        port,
        &format!(
            "GET /api/status HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nX-Pad: {huge_header}\r\nConnection: close\r\n\r\n"
        ),
    );
    // Connection closed by server due to header limit (`Err`) is also valid.
    if let Ok(resp) = huge_hdr_res {
        assert!(
            resp.status == 431 || resp.status == 400,
            "oversized headers must fail with 431/400, got {resp:?}"
        );
    }

    // 3. Slowloris client (sends incomplete headers and stalls) is closed promptly after header_read_timeout.
    {
        let mut slow = TcpStream::connect(("127.0.0.1", port)).expect("connect slow client");
        slow.set_read_timeout(Some(Duration::from_secs(2)))
            .expect("set timeout");
        slow.write_all(b"GET /api/status HTTP/1.1\r\nHost: 127.0.0.1:")
            .expect("write partial headers");
        let start = std::time::Instant::now();
        let mut buf = [0u8; 256];
        let n = slow.read(&mut buf).unwrap_or(0);
        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_secs(2),
            "slow client should be terminated near 250ms header timeout, took {elapsed:?}"
        );
        if n > 0 {
            let txt = String::from_utf8_lossy(&buf[..n]);
            assert!(
                !txt.contains("200 OK"),
                "slow client must never succeed: {txt}"
            );
        }
    }

    // 3b. Slow request body client (valid headers, stalls mid-body) gets 408 Request Timeout.
    {
        let mut slow_body =
            TcpStream::connect(("127.0.0.1", port)).expect("connect slow body client");
        slow_body
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("set timeout");
        let partial_req = format!(
            "POST /api/engine/start HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nOrigin: http://127.0.0.1:{port}\r\nX-SpeedIA-CSRF: {csrf}\r\nSec-Fetch-Site: same-origin\r\nContent-Type: application/json\r\nContent-Length: 48\r\nConnection: close\r\n\r\n{{\"mod"
        );
        slow_body
            .write_all(partial_req.as_bytes())
            .expect("write partial body");
        let start = std::time::Instant::now();
        let mut resp_bytes = Vec::new();
        let _ = slow_body.read_to_end(&mut resp_bytes);
        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_secs(2),
            "slow body should time out near 250ms, took {elapsed:?}"
        );
        let txt = String::from_utf8_lossy(&resp_bytes);
        assert!(
            txt.contains("408 Request Timeout") || txt.is_empty(),
            "expected 408 or closed socket on slow body, got: {txt}"
        );
    }

    // 4. Connection limit (max 8 concurrent connections): 9th connection receives 503 immediately.
    // Use longer header timeout in a fresh server so all 8 held connections stay open reliably.
    state.web_panel.stop();
    let cfg_conn = WebPanelConfig {
        header_read_timeout: Duration::from_secs(5),
        max_concurrent_connections: 8,
        ..WebPanelConfig::default()
    };
    let snap2 = state
        .web_panel
        .start_with_config(state.clone(), cfg_conn)
        .expect("restart panel for conn limit");
    let port2 = snap2.active_port.expect("port2");

    let mut held_sockets = Vec::new();
    for _ in 0..8 {
        let mut s = TcpStream::connect(("127.0.0.1", port2)).expect("open held conn");
        s.write_all(b"GET /api/status HTTP/1.1\r\n")
            .expect("write partial line");
        held_sockets.push(s);
    }
    // Give the accept loop a moment to acquire all 8 semaphore permits.
    std::thread::sleep(Duration::from_millis(80));

    let ninth = send_raw_http(
        port2,
        &format!(
            "GET /api/status HTTP/1.1\r\nHost: 127.0.0.1:{port2}\r\nConnection: close\r\n\r\n"
        ),
    )
    .expect("9th connection response");
    assert_eq!(
        ninth.status, 503,
        "9th simultaneous connection must receive 503 Service Unavailable: {ninth:?}"
    );

    for s in held_sockets {
        let _ = s.shutdown(Shutdown::Both);
    }
    state.web_panel.stop();
    state.telemetry.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn live_web_panel_lists_opaque_models_profiles_streams_sse_and_starts_stops_fake_engine() {
    let (root, state) = make_test_state("live_flow");

    // Compile fake_llama_server.rs so we can test real POST /api/engine/start & /stop cleanly.
    let bin_dir = root.join("bin");
    std::fs::create_dir_all(&bin_dir).expect("create bin dir");
    let fake_bin = bin_dir.join(server_exe_name());
    let fake_src = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("tests")
        .join("fixtures")
        .join("fake_llama_server.rs");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
    let compile_status = std::process::Command::new(rustc)
        .arg(&fake_src)
        .arg("-o")
        .arg(&fake_bin)
        .status()
        .expect("compile fake_llama_server");
    assert!(
        compile_status.success(),
        "rustc failed on fake_llama_server.rs"
    );

    // Pick a free loopback port for fake_llama_server.
    let srv_port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").expect("free port");
        l.local_addr().expect("addr").port()
    };
    let settings = EngineSettings {
        custom_binary_path: Some(fake_bin),
        selected_engine_id: Some("custom:user".to_owned()),
        port: srv_port,
        system_dry_run: true,
        ..EngineSettings::default()
    };
    save_settings(&state.paths, &settings).expect("save settings");

    let fixtures_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("tests")
        .join("fixtures");
    add_model_folder_for_state(&state, &fixtures_dir).expect("add fixtures folder");

    // Zero telemetry polling before any SSE client connects and while engine is stopped.
    assert_eq!(state.telemetry.sample_count(), 0);

    let snap = state
        .web_panel
        .start(state.clone(), None)
        .expect("start panel");
    let port = snap.active_port.expect("port");
    let token = extract_token_from_url(snap.url_with_token.as_deref().expect("url"));
    let (cookie, csrf) = login_and_get_session(port, &token);

    // 1. GET /api/models returns opaque IDs and ZERO local filesystem paths.
    let models_resp = send_raw_http(
        port,
        &format!("GET /api/models HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n"),
    )
    .expect("get models");
    assert_eq!(models_resp.status, 200);
    let fixtures_dir_str = fixtures_dir.to_string_lossy().into_owned();
    assert!(
        !models_resp.body.contains(&fixtures_dir_str)
            && !models_resp.body.contains("tests\\fixtures"),
        "GET /api/models must NEVER expose full filesystem paths: {}",
        models_resp.body
    );
    let models_json: serde_json::Value =
        serde_json::from_str(&models_resp.body).expect("parse models");
    let models_arr = models_json["models"].as_array().expect("models array");
    assert!(!models_arr.is_empty());
    let model_id = models_arr[0]["id"]
        .as_str()
        .expect("opaque model id")
        .to_owned();
    assert!(model_id.starts_with("m_"));

    // 2. GET /api/profiles returns opaque profile IDs and ZERO paths.
    let profiles_resp = send_raw_http(
        port,
        &format!("GET /api/profiles HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n"),
    )
    .expect("get profiles");
    assert_eq!(profiles_resp.status, 200);
    let profiles_json: serde_json::Value =
        serde_json::from_str(&profiles_resp.body).expect("parse profiles");
    let profiles_arr = profiles_json["profiles"]
        .as_array()
        .expect("profiles array");
    assert!(profiles_arr.len() >= 3);
    let profile_id = profiles_arr[0]["id"]
        .as_str()
        .expect("opaque profile id")
        .to_owned();
    assert!(profile_id.starts_with("p_"));

    // 3. Connect authenticated SSE (/events) -> increments web_clients and streams initial event.
    let mut sse_stream = TcpStream::connect(("127.0.0.1", port)).expect("connect sse");
    sse_stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .expect("set sse timeout");
    sse_stream
        .write_all(
            format!(
                "GET /events HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nAccept: text/event-stream\r\n\r\n"
            )
            .as_bytes(),
        )
        .expect("write sse req");
    let mut sse_buf = [0u8; 2048];
    let n = sse_stream
        .read(&mut sse_buf)
        .expect("read sse header+initial");
    let sse_text = String::from_utf8_lossy(&sse_buf[..n]);
    assert!(
        sse_text.contains("200 OK"),
        "expected SSE 200 OK: {sse_text}"
    );
    assert!(sse_text.contains("text/event-stream"));
    assert_eq!(state.telemetry.web_client_count(), 1);

    // 4a. POST /api/engine/start with an unknown opaque ID returns 400 and leaks no paths.
    let bad_start_body =
        r#"{"model_id":"m_000000000000000000000000","profile_id":"p_000000000000000000000000"}"#;
    let bad_start_resp = send_raw_http(
        port,
        &format!(
            "POST /api/engine/start HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nOrigin: http://127.0.0.1:{port}\r\nX-SpeedIA-CSRF: {csrf}\r\nSec-Fetch-Site: same-origin\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{bad_start_body}",
            bad_start_body.len()
        ),
    )
    .expect("bad opaque id start");
    assert_eq!(bad_start_resp.status, 400);
    assert!(
        !bad_start_resp
            .body
            .contains(root.to_string_lossy().as_ref())
    );

    // 4b. POST /api/engine/start with valid opaque IDs + Origin + X-SpeedIA-CSRF starts fake_llama_server.
    let start_body = serde_json::json!({
        "model_id": model_id,
        "profile_id": profile_id,
    })
    .to_string();
    let start_resp = send_raw_http(
        port,
        &format!(
            "POST /api/engine/start HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nOrigin: http://127.0.0.1:{port}\r\nX-SpeedIA-CSRF: {csrf}\r\nSec-Fetch-Site: same-origin\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{start_body}",
            start_body.len()
        ),
    )
    .expect("start engine via web panel");
    assert_eq!(start_resp.status, 200, "start failed: {start_resp:?}");
    assert!(
        !start_resp.body.contains(root.to_string_lossy().as_ref()),
        "status response must never leak local directory path: {}",
        start_resp.body
    );

    // Wait briefly for the async health probe to transition fake_llama_server from Starting -> Running.
    let start_deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut running_status = state.manager.snapshot().status;
    while matches!(running_status, EngineStatus::Starting)
        && std::time::Instant::now() < start_deadline
    {
        std::thread::sleep(Duration::from_millis(40));
        running_status = state.manager.snapshot().status;
    }
    assert!(
        matches!(running_status, EngineStatus::Running { .. }),
        "expected Running engine after web start, got {running_status:?}"
    );

    // Verify GET /api/status reflects running state and engine_kind without leaking filesystem paths.
    let status_resp = send_raw_http(
        port,
        &format!("GET /api/status HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n"),
    )
    .expect("get status while running");
    assert_eq!(status_resp.status, 200);
    assert!(status_resp.body.contains("\"running\""));
    let status_json: serde_json::Value =
        serde_json::from_str(&status_resp.body).expect("parse status json");
    assert_eq!(
        status_json["engine_kind"], "llama_cpp",
        "GET /api/status must report running engine_kind: {}",
        status_resp.body
    );
    assert!(!status_resp.body.contains(root.to_string_lossy().as_ref()));

    // Verify GET /api/logs omits log_file_path and does not leak local paths (checked both raw and JSON-decoded
    // so Windows backslash JSON escaping cannot hide path leaks).
    let logs_resp = send_raw_http(
        port,
        &format!("GET /api/logs HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n"),
    )
    .expect("get logs");
    assert_eq!(logs_resp.status, 200);
    let root_str = root.to_string_lossy().into_owned();
    let root_json_escaped = serde_json::to_string(&root_str)
        .expect("escape root")
        .trim_matches('"')
        .to_owned();
    let fixtures_json_escaped = serde_json::to_string(&fixtures_dir_str)
        .expect("escape fixtures dir")
        .trim_matches('"')
        .to_owned();
    assert!(
        !logs_resp.body.contains("log_file_path")
            && !logs_resp.body.contains(&root_str)
            && !logs_resp.body.contains(&root_json_escaped)
            && !logs_resp.body.contains(&fixtures_dir_str)
            && !logs_resp.body.contains(&fixtures_json_escaped),
        "GET /api/logs must never expose log_file_path or local paths: {}",
        logs_resp.body
    );
    let logs_json: serde_json::Value =
        serde_json::from_str(&logs_resp.body).expect("parse logs json");
    let log_lines = logs_json["lines"].as_array().expect("log lines array");
    assert!(!log_lines.is_empty(), "expected non-empty engine logs");
    let mut saw_healthy_url = false;
    for entry in log_lines {
        let line = entry["line"].as_str().expect("log line string");
        assert!(
            !line.contains(&root_str) && !line.contains(&fixtures_dir_str),
            "decoded log line leaked local filesystem path: {line}"
        );
        if line.contains(&format!("http://127.0.0.1:{srv_port}")) {
            saw_healthy_url = true;
        }
    }
    assert!(
        saw_healthy_url,
        "sanitized logs should still preserve loopback health endpoint URL: {}",
        logs_resp.body
    );

    // 5. POST /api/engine/stop stops the running server cleanly.
    let stop_resp = send_raw_http(
        port,
        &format!(
            "POST /api/engine/stop HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nOrigin: http://127.0.0.1:{port}\r\nX-SpeedIA-CSRF: {csrf}\r\nSec-Fetch-Site: same-origin\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
        ),
    )
    .expect("stop engine via web panel");
    assert_eq!(stop_resp.status, 200, "stop failed: {stop_resp:?}");
    assert_eq!(state.manager.snapshot().status, EngineStatus::Stopped);

    // 6. Rotating token closes the live SSE stream and returns telemetry web_client_count to 0.
    let _ = state.web_panel.rotate_token().expect("rotate token");
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while state.telemetry.web_client_count() > 0 && std::time::Instant::now() < deadline {
        let mut drain = [0u8; 256];
        let _ = sse_stream.read(&mut drain);
        std::thread::sleep(Duration::from_millis(25));
    }
    drop(sse_stream);
    assert_eq!(
        state.telemetry.web_client_count(),
        0,
        "rotating token must disconnect SSE clients and restore zero-polling state"
    );

    let _ = Path::new(&root);
    state.web_panel.stop();
    state.telemetry.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn web_panel_rejects_start_when_ollama_preferred_or_running() {
    let (root, state) = make_test_state("ux05_ollama_guard");

    let bin_dir = root.join("bin");
    std::fs::create_dir_all(&bin_dir).expect("create bin dir");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());

    let fake_llama_bin = bin_dir.join(server_exe_name());
    let fake_llama_src = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("tests")
        .join("fixtures")
        .join("fake_llama_server.rs");
    assert!(
        std::process::Command::new(&rustc)
            .arg(&fake_llama_src)
            .arg("-o")
            .arg(&fake_llama_bin)
            .status()
            .expect("compile fake_llama_server")
            .success(),
        "rustc failed on fake_llama_server.rs"
    );

    let fake_ollama_bin = bin_dir.join(ollama_exe_name());
    let fake_ollama_src = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("tests")
        .join("fixtures")
        .join("fake_ollama.rs");
    assert!(
        std::process::Command::new(&rustc)
            .arg(&fake_ollama_src)
            .arg("-o")
            .arg(&fake_ollama_bin)
            .status()
            .expect("compile fake_ollama")
            .success(),
        "rustc failed on fake_ollama.rs"
    );

    let llama_port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").expect("llama free port");
        l.local_addr().expect("addr").port()
    };
    let ollama_port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").expect("ollama free port");
        l.local_addr().expect("addr").port()
    };

    let settings = EngineSettings {
        active_engine_kind: EngineKind::Ollama,
        custom_binary_path: Some(fake_llama_bin.clone()),
        selected_engine_id: Some("custom:user".to_owned()),
        ollama_binary_path: Some(fake_ollama_bin.clone()),
        ollama_port,
        port: llama_port,
        system_dry_run: true,
        ..EngineSettings::default()
    };
    save_settings(&state.paths, &settings).expect("save settings");

    let fixtures_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("tests")
        .join("fixtures");
    add_model_folder_for_state(&state, &fixtures_dir).expect("add fixtures folder");

    let snap = state
        .web_panel
        .start(state.clone(), None)
        .expect("start panel");
    let port = snap.active_port.expect("port");
    let token = extract_token_from_url(snap.url_with_token.as_deref().expect("url"));
    let (cookie, csrf) = login_and_get_session(port, &token);

    let models_resp = send_raw_http(
        port,
        &format!("GET /api/models HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n"),
    )
    .expect("get models");
    let models_json: serde_json::Value =
        serde_json::from_str(&models_resp.body).expect("parse models");
    let model_id = models_json["models"][0]["id"]
        .as_str()
        .expect("model id")
        .to_owned();

    let profiles_resp = send_raw_http(
        port,
        &format!("GET /api/profiles HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n"),
    )
    .expect("get profiles");
    let profiles_json: serde_json::Value =
        serde_json::from_str(&profiles_resp.body).expect("parse profiles");
    let profile_id = profiles_json["profiles"][0]["id"]
        .as_str()
        .expect("profile id")
        .to_owned();

    let start_body = serde_json::json!({
        "model_id": model_id,
        "profile_id": profile_id,
    })
    .to_string();

    // Case A: preference is Ollama (nothing running yet) -> must reject 409 and NOT start llama.cpp.
    let status_a = send_raw_http(
        port,
        &format!("GET /api/status HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n"),
    )
    .expect("status A");
    let status_a_json: serde_json::Value =
        serde_json::from_str(&status_a.body).expect("parse status A");
    assert_eq!(status_a_json["preferred_engine_kind"], "ollama");

    let start_a = send_raw_http(
        port,
        &format!(
            "POST /api/engine/start HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nOrigin: http://127.0.0.1:{port}\r\nX-SpeedIA-CSRF: {csrf}\r\nSec-Fetch-Site: same-origin\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{start_body}",
            start_body.len()
        ),
    )
    .expect("start A");
    assert_eq!(
        start_a.status, 409,
        "start must be rejected when Ollama is preferred: {start_a:?}"
    );
    assert!(
        start_a.body.to_ascii_lowercase().contains("ollama"),
        "expected clear Ollama rejection message: {}",
        start_a.body
    );
    assert_eq!(state.manager.snapshot().status, EngineStatus::Stopped);

    // Case B: Ollama IS running, even if preference was switched to llama.cpp -> must reject 409 without stopping Ollama.
    let ollama_cfg = speedia_core::engine_config::EngineConfig {
        port: ollama_port,
        ..speedia_core::engine_config::EngineConfig::default()
    };
    let mut opts = LifecycleOptions::default();
    opts.system_tuning.dry_run = true;
    state
        .manager
        .start_ollama(
            &fake_ollama_bin,
            ollama_cfg,
            Some("qwen2.5:3b".to_owned()),
            opts,
        )
        .expect("start fake ollama");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !matches!(
        state.manager.snapshot().status,
        EngineStatus::Running { .. }
    ) && std::time::Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(40));
    }
    let ollama_before = state.manager.snapshot();
    assert_eq!(ollama_before.engine_kind, EngineKind::Ollama);
    let ollama_pid = ollama_before.pid.expect("ollama pid");

    let mut flipped = settings.clone();
    flipped.active_engine_kind = EngineKind::LlamaCpp;
    save_settings(&state.paths, &flipped).expect("flip preference to llama.cpp");

    let status_b = send_raw_http(
        port,
        &format!("GET /api/status HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n"),
    )
    .expect("status B");
    let status_b_json: serde_json::Value =
        serde_json::from_str(&status_b.body).expect("parse status B");
    assert_eq!(status_b_json["engine_kind"], "ollama");
    assert_eq!(status_b_json["active_model_name"], "qwen2.5:3b");
    assert!(status_b_json["active_model_id"].is_null());

    let start_b = send_raw_http(
        port,
        &format!(
            "POST /api/engine/start HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nOrigin: http://127.0.0.1:{port}\r\nX-SpeedIA-CSRF: {csrf}\r\nSec-Fetch-Site: same-origin\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{start_body}",
            start_body.len()
        ),
    )
    .expect("start B");
    assert_eq!(
        start_b.status, 409,
        "start must be rejected while Ollama is running: {start_b:?}"
    );
    assert!(
        start_b.body.to_ascii_lowercase().contains("ollama"),
        "expected clear Ollama running message: {}",
        start_b.body
    );

    let ollama_after = state.manager.snapshot();
    assert_eq!(ollama_after.engine_kind, EngineKind::Ollama);
    assert!(matches!(ollama_after.status, EngineStatus::Running { .. }));
    assert_eq!(
        ollama_after.pid,
        Some(ollama_pid),
        "web panel must NEVER stop the running Ollama process"
    );

    let _ = state.manager.stop();
    state.web_panel.stop();
    state.telemetry.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn h4_01_cross_site_and_absent_cookie_never_lockout_and_rotate_resets_limiter() {
    let (root, state) = make_test_state("h4_01_rate_limiter");
    let cfg = WebPanelConfig {
        auth_max_failures: 5,
        auth_window: Duration::from_secs(60),
        auth_lockout: Duration::from_secs(60),
        ..WebPanelConfig::default()
    };
    let snap = state
        .web_panel
        .start_with_config(state.clone(), cfg)
        .expect("start panel");
    let port = snap.active_port.expect("port");
    let token1 = extract_token_from_url(snap.url_with_token.as_deref().expect("url"));

    // (a) 10 cross-site and same-site requests to /?t=bad and /api/status must return 403 and NEVER lock out.
    for i in 0..10 {
        let sfs = if i % 2 == 0 {
            "cross-site"
        } else {
            "same-site"
        };
        let path = if i % 2 == 0 {
            format!("/?t=bad{i}")
        } else {
            "/api/status".to_owned()
        };
        let resp = send_raw_http(
            port,
            &format!(
                "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nSec-Fetch-Site: {sfs}\r\nConnection: close\r\n\r\n"
            ),
        )
        .expect("cross/same-site req");
        assert_eq!(
            resp.status, 403,
            "expected 403 for Sec-Fetch-Site: {sfs} on {path}, got {resp:?}"
        );
    }

    // (b) 10 requests with NO cookie and NO ?t= must return 401 and NEVER lock out.
    for _ in 0..10 {
        let resp = send_raw_http(
            port,
            &format!(
                "GET /api/status HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
            ),
        )
        .expect("absent cookie req");
        assert_eq!(resp.status, 401, "expected 401 for absent cookie");
    }

    // Valid token must still succeed immediately!
    let (_cookie, _csrf) = login_and_get_session(port, &token1);

    // (c) 5 explicit invalid token handshake attempts trigger 429 lockout.
    for i in 0..4 {
        let resp = send_raw_http(
            port,
            &format!(
                "GET /?t=wrong{i} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
            ),
        )
        .expect("wrong token");
        assert_eq!(resp.status, 401);
    }
    let fifth = send_raw_http(
        port,
        &format!("GET /?t=wrong4 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
    )
    .expect("fifth bad token");
    assert_eq!(fifth.status, 429);

    // Rotating token clears the active 429 lockout so the new valid token succeeds immediately.
    let rotated = state.web_panel.rotate_token().expect("rotate token");
    let token2 = extract_token_from_url(rotated.url_with_token.as_deref().expect("url2"));
    let (_cookie2, _csrf2) = login_and_get_session(port, &token2);

    state.web_panel.stop();
    state.telemetry.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn h4_02_telemetry_http_and_sse_redact_local_paths() {
    let (root, state) = make_test_state("h4_02_telemetry_redact");
    let secret_path = r"C:\Users\Alice\AppData\Local\SpeedIA\engines\llama-server.exe";
    let secret_reason = format!("auto-restart failed: missing binary at {secret_path}");

    let snap = state
        .web_panel
        .start(state.clone(), None)
        .expect("start panel");
    let port = snap.active_port.expect("port");
    let token = extract_token_from_url(snap.url_with_token.as_deref().expect("url"));
    let (cookie, _csrf) = login_and_get_session(port, &token);

    // Connect SSE stream first to verify telemetry_sample broadcast redaction.
    let mut sse_stream = TcpStream::connect(("127.0.0.1", port)).expect("connect sse");
    sse_stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("set timeout");
    sse_stream
        .write_all(
            format!(
                "GET /events HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nAccept: text/event-stream\r\n\r\n"
            )
            .as_bytes(),
        )
        .expect("write sse");
    let mut init_buf = [0u8; 2048];
    let _ = sse_stream.read(&mut init_buf);

    let fake_sample = speedia_engine::TelemetrySample {
        timestamp_unix_ms: 1_700_000_000_000,
        engine_status: EngineStatus::Failed {
            reason: secret_reason.clone(),
        },
        engine_pid: None,
        system_cpu_percent: speedia_core::hardware::Detected::unknown(format!(
            "probe failed reading {secret_path}"
        )),
        system_ram_used_bytes: speedia_core::hardware::Detected::known(1024),
        system_ram_total_bytes: speedia_core::hardware::Detected::known(4096),
        engine_cpu_percent: None,
        engine_ram_bytes: None,
        tokens_per_sec: speedia_core::hardware::Detected::unknown("stopped"),
        prompt_tokens_per_sec: speedia_core::hardware::Detected::unknown("stopped"),
        tokens_unavailable_code: None,
        requests_processing: None,
        hardware: speedia_core::telemetry::HardwareTelemetrySample::all_unavailable(
            format!("sensor error at {secret_path}"),
            speedia_core::telemetry::TelemetryUnavailableCode::GpuTelemetryUnavailable,
        ),
    };

    state.web_panel.broadcast_telemetry(&fake_sample);
    let mut sse_payload = String::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while !sse_payload.contains("telemetry_sample") && std::time::Instant::now() < deadline {
        let mut sse_ev_buf = [0u8; 4096];
        match sse_stream.read(&mut sse_ev_buf) {
            Ok(0) => break,
            Ok(n) => sse_payload.push_str(&String::from_utf8_lossy(&sse_ev_buf[..n])),
            Err(_) => break,
        }
    }
    assert!(
        sse_payload.contains("telemetry_sample"),
        "expected telemetry_sample SSE frame: {sse_payload}"
    );
    assert!(
        !sse_payload.contains("Alice") && !sse_payload.contains("AppData"),
        "SSE telemetry_sample leaked local path: {sse_payload}"
    );

    // Also verify GET /api/telemetry returns 200 without leaking local paths.
    let tel_resp = send_raw_http(
        port,
        &format!(
            "GET /api/telemetry HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n"
        ),
    )
    .expect("get telemetry");
    assert_eq!(tel_resp.status, 200);
    assert!(!tel_resp.body.contains("Alice") && !tel_resp.body.contains("AppData"));

    drop(sse_stream);
    state.web_panel.stop();
    state.telemetry.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn h4_06_one_time_token_is_consumed_and_evicted_or_expired_sessions_close_sse() {
    let (root, state) = make_test_state("h4_06_token_ttl");
    let snap = state
        .web_panel
        .start(state.clone(), None)
        .expect("start panel");
    let port = snap.active_port.expect("port");
    let token = extract_token_from_url(snap.url_with_token.as_deref().expect("url"));

    // First exchange succeeds.
    let (cookie1, _csrf1) = login_and_get_session(port, &token);
    assert!(
        state.web_panel.snapshot().url_with_token.is_none(),
        "consumed one-time token URL must be cleared from snapshot"
    );

    // Reusing the same token must return 401 Unauthorized.
    let reuse = send_raw_http(
        port,
        &format!("GET /?t={token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
    )
    .expect("reuse token");
    assert_eq!(reuse.status, 401, "one-time token must not be reusable");

    // Existing session remains valid.
    let status_ok = send_raw_http(
        port,
        &format!(
            "GET /api/status HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie1}\r\nConnection: close\r\n\r\n"
        ),
    )
    .expect("status with cookie1");
    assert_eq!(status_ok.status, 200);

    // Connect SSE stream for session 1.
    let mut sse1 = TcpStream::connect(("127.0.0.1", port)).expect("connect sse1");
    sse1.set_read_timeout(Some(Duration::from_secs(2)))
        .expect("set sse1 timeout");
    sse1.write_all(
        format!(
            "GET /events HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie1}\r\nAccept: text/event-stream\r\n\r\n"
        )
        .as_bytes(),
    )
    .expect("write sse1");
    let mut sse_init = [0u8; 2048];
    let _ = sse1.read(&mut sse_init);
    assert_eq!(state.telemetry.web_client_count(), 1);

    // Generate 16 additional one-time links without invalidating active sessions until FIFO evicts session 1.
    for i in 0..16 {
        let next_snap = state
            .web_panel
            .generate_access_link()
            .expect("generate access link");
        let next_token =
            extract_token_from_url(next_snap.url_with_token.as_deref().expect("next url"));
        let (_c, _csrf) = login_and_get_session(port, &next_token);
        if i == 0 {
            // Session 1 must still be alive when only 2 sessions exist.
            let still_ok = send_raw_http(
                port,
                &format!(
                    "GET /api/status HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie1}\r\nConnection: close\r\n\r\n"
                ),
            )
            .expect("session1 still valid");
            assert_eq!(still_ok.status, 200);
        }
    }

    // After 17 total sessions, session 1 must be evicted AND its SSE stream closed.
    let evicted_http = send_raw_http(
        port,
        &format!(
            "GET /api/status HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie1}\r\nConnection: close\r\n\r\n"
        ),
    )
    .expect("evicted session1");
    assert_eq!(evicted_http.status, 401);

    let evict_deadline = std::time::Instant::now() + Duration::from_secs(2);
    while state.telemetry.web_client_count() > 0 && std::time::Instant::now() < evict_deadline {
        let mut drain = [0u8; 256];
        let _ = sse1.read(&mut drain);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        state.telemetry.web_client_count(),
        0,
        "evicted session must close its SSE stream"
    );
    drop(sse1);

    // Short session TTL expires both HTTP cookie requests and open SSE streams.
    state.web_panel.stop();
    let short_cfg = WebPanelConfig {
        session_ttl: Duration::from_millis(250),
        ..WebPanelConfig::default()
    };
    let snap_ttl = state
        .web_panel
        .start_with_config(state.clone(), short_cfg)
        .expect("start short ttl panel");
    let port_ttl = snap_ttl.active_port.expect("port ttl");
    let token_ttl = extract_token_from_url(snap_ttl.url_with_token.as_deref().expect("url ttl"));
    let (cookie_ttl, _csrf_ttl) = login_and_get_session(port_ttl, &token_ttl);

    let mut sse_ttl = TcpStream::connect(("127.0.0.1", port_ttl)).expect("connect sse ttl");
    sse_ttl
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("set sse ttl timeout");
    sse_ttl
        .write_all(
            format!(
                "GET /events HTTP/1.1\r\nHost: 127.0.0.1:{port_ttl}\r\nCookie: {cookie_ttl}\r\nAccept: text/event-stream\r\n\r\n"
            )
            .as_bytes(),
        )
        .expect("write sse ttl");
    let _ = sse_ttl.read(&mut sse_init);
    assert_eq!(state.telemetry.web_client_count(), 1);

    std::thread::sleep(Duration::from_millis(400));

    let expired_http = send_raw_http(
        port_ttl,
        &format!(
            "GET /api/status HTTP/1.1\r\nHost: 127.0.0.1:{port_ttl}\r\nCookie: {cookie_ttl}\r\nConnection: close\r\n\r\n"
        ),
    )
    .expect("expired session http");
    assert_eq!(expired_http.status, 401);

    let ttl_deadline = std::time::Instant::now() + Duration::from_secs(2);
    while state.telemetry.web_client_count() > 0 && std::time::Instant::now() < ttl_deadline {
        let mut drain = [0u8; 256];
        let _ = sse_ttl.read(&mut drain);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        state.telemetry.web_client_count(),
        0,
        "expired session must close its SSE stream"
    );
    drop(sse_ttl);

    state.web_panel.stop();
    state.telemetry.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn h4_05_get_api_and_events_require_same_origin_sec_fetch_site() {
    let (root, state) = make_test_state("h4_05_sfs_get");
    let snap = state
        .web_panel
        .start(state.clone(), None)
        .expect("start panel");
    let port = snap.active_port.expect("port");
    let token = extract_token_from_url(snap.url_with_token.as_deref().expect("url"));
    let (cookie, _csrf) = login_and_get_session(port, &token);

    // Non-same-origin Sec-Fetch-Site on GET /api/* and /events must be rejected with 403 (even with valid cookie).
    for path in ["/api/status", "/api/models", "/events"] {
        for sfs in ["same-site", "cross-site", "none"] {
            let resp = send_raw_http(
                port,
                &format!(
                    "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nSec-Fetch-Site: {sfs}\r\nConnection: close\r\n\r\n"
                ),
            )
            .expect("sfs get req");
            assert_eq!(
                resp.status, 403,
                "GET {path} with Sec-Fetch-Site: {sfs} must return 403, got {resp:?}"
            );
        }
    }

    // Same-origin Sec-Fetch-Site succeeds (and prior 403s did not trip the rate limiter).
    let ok_status = send_raw_http(
        port,
        &format!(
            "GET /api/status HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nSec-Fetch-Site: same-origin\r\nConnection: close\r\n\r\n"
        ),
    )
    .expect("same-origin status");
    assert_eq!(ok_status.status, 200);

    // Top-level navigation GET / with Sec-Fetch-Site: none and Sec-Fetch-Mode: navigate remains allowed.
    let ok_nav = send_raw_http(
        port,
        &format!(
            "GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nSec-Fetch-Site: none\r\nSec-Fetch-Mode: navigate\r\nConnection: close\r\n\r\n"
        ),
    )
    .expect("nav get /");
    assert_eq!(ok_nav.status, 200);

    state.web_panel.stop();
    state.telemetry.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn h4_04_web_panel_refuses_stop_when_ollama_preferred_or_running() {
    let (root, state) = make_test_state("h4_04_stop_guard");
    let bin_dir = root.join("bin");
    std::fs::create_dir_all(&bin_dir).expect("create bin dir");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());

    let fake_ollama_bin = bin_dir.join(ollama_exe_name());
    let fake_ollama_src = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("tests")
        .join("fixtures")
        .join("fake_ollama.rs");
    assert!(
        std::process::Command::new(&rustc)
            .arg(&fake_ollama_src)
            .arg("-o")
            .arg(&fake_ollama_bin)
            .status()
            .expect("compile fake_ollama")
            .success(),
        "rustc failed on fake_ollama.rs"
    );

    let ollama_port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").expect("free port");
        l.local_addr().expect("addr").port()
    };
    let settings = EngineSettings {
        active_engine_kind: EngineKind::Ollama,
        ollama_binary_path: Some(fake_ollama_bin.clone()),
        ollama_port,
        system_dry_run: true,
        ..EngineSettings::default()
    };
    save_settings(&state.paths, &settings).expect("save settings");

    let snap = state
        .web_panel
        .start(state.clone(), None)
        .expect("start panel");
    let port = snap.active_port.expect("port");
    let token = extract_token_from_url(snap.url_with_token.as_deref().expect("url"));
    let (cookie, csrf) = login_and_get_session(port, &token);

    // Case A: Ollama preferred (nothing running) -> POST /api/engine/stop returns 409.
    let stop_a = send_raw_http(
        port,
        &format!(
            "POST /api/engine/stop HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nOrigin: http://127.0.0.1:{port}\r\nX-SpeedIA-CSRF: {csrf}\r\nSec-Fetch-Site: same-origin\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
        ),
    )
    .expect("stop A");
    assert_eq!(
        stop_a.status, 409,
        "stop must return 409 when Ollama is preferred: {stop_a:?}"
    );

    // Case B: Ollama IS running, even after preference flipped to llama.cpp -> POST /api/engine/stop returns 409 and Ollama stays running!
    let ollama_cfg = speedia_core::engine_config::EngineConfig {
        port: ollama_port,
        ..speedia_core::engine_config::EngineConfig::default()
    };
    let mut opts = LifecycleOptions::default();
    opts.system_tuning.dry_run = true;
    state
        .manager
        .start_ollama(
            &fake_ollama_bin,
            ollama_cfg,
            Some("qwen2.5:3b".to_owned()),
            opts,
        )
        .expect("start fake ollama");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !matches!(
        state.manager.snapshot().status,
        EngineStatus::Running { .. }
    ) && std::time::Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(40));
    }
    let ollama_pid = state.manager.snapshot().pid.expect("ollama pid");

    let mut flipped = settings.clone();
    flipped.active_engine_kind = EngineKind::LlamaCpp;
    save_settings(&state.paths, &flipped).expect("flip preference");

    let stop_b = send_raw_http(
        port,
        &format!(
            "POST /api/engine/stop HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nOrigin: http://127.0.0.1:{port}\r\nX-SpeedIA-CSRF: {csrf}\r\nSec-Fetch-Site: same-origin\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
        ),
    )
    .expect("stop B");
    assert_eq!(
        stop_b.status, 409,
        "stop must return 409 when Ollama is running: {stop_b:?}"
    );

    let after = state.manager.snapshot();
    assert_eq!(after.engine_kind, EngineKind::Ollama);
    assert!(matches!(after.status, EngineStatus::Running { .. }));
    assert_eq!(after.pid, Some(ollama_pid));

    let _ = state.manager.stop();
    state.web_panel.stop();
    state.telemetry.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn h4_03_post_stop_and_start_enforce_single_json_content_type_before_body() {
    let (root, state) = make_test_state("h4_03_content_type");
    let snap = state
        .web_panel
        .start(state.clone(), None)
        .expect("start panel");
    let port = snap.active_port.expect("port");
    let token = extract_token_from_url(snap.url_with_token.as_deref().expect("url"));
    let (cookie, csrf) = login_and_get_session(port, &token);

    let cases = [
        ("missing Content-Type", ""),
        ("text/plain", "Content-Type: text/plain\r\n"),
        (
            "duplicate Content-Type",
            "Content-Type: application/json\r\nContent-Type: text/plain\r\n",
        ),
    ];

    for (label, ct_hdr) in cases {
        let stop_resp = send_raw_http(
            port,
            &format!(
                "POST /api/engine/stop HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nOrigin: http://127.0.0.1:{port}\r\nX-SpeedIA-CSRF: {csrf}\r\nSec-Fetch-Site: same-origin\r\n{ct_hdr}Content-Length: 2\r\nConnection: close\r\n\r\n{{}}"
            ),
        )
        .expect("stop ct req");
        assert_eq!(
            stop_resp.status, 415,
            "POST /api/engine/stop ({label}) must return 415, got {stop_resp:?}"
        );
    }

    let dup_start = send_raw_http(
        port,
        &format!(
            "POST /api/engine/start HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nOrigin: http://127.0.0.1:{port}\r\nX-SpeedIA-CSRF: {csrf}\r\nSec-Fetch-Site: same-origin\r\nContent-Type: application/json\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
        ),
    )
    .expect("dup start ct req");
    assert_eq!(
        dup_start.status, 415,
        "POST /api/engine/start with duplicate Content-Type must return 415, got {dup_start:?}"
    );

    state.web_panel.stop();
    state.telemetry.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn h4_07_stalled_sse_client_is_evicted_when_channel_fills() {
    let (root, state) = make_test_state("h4_07_sse_evict");
    let cfg = WebPanelConfig {
        write_timeout: Duration::from_millis(200),
        ..WebPanelConfig::default()
    };
    let snap = state
        .web_panel
        .start_with_config(state.clone(), cfg)
        .expect("start panel");
    let port = snap.active_port.expect("port");
    let token = extract_token_from_url(snap.url_with_token.as_deref().expect("url"));
    let (cookie, _csrf) = login_and_get_session(port, &token);

    // Connect an SSE client and NEVER read from it while flooding events past OS TCP + mpsc buffers.
    let mut stalled = TcpStream::connect(("127.0.0.1", port)).expect("connect stalled sse");
    stalled
        .write_all(
            format!(
                "GET /events HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nAccept: text/event-stream\r\n\r\n"
            )
            .as_bytes(),
        )
        .expect("write sse req");

    let ready_deadline = std::time::Instant::now() + Duration::from_secs(2);
    while state.telemetry.web_client_count() < 1 && std::time::Instant::now() < ready_deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(state.telemetry.web_client_count(), 1);

    let pad = "x".repeat(3800);
    for seq in 0..3000 {
        state.web_panel.broadcast_log(&speedia_engine::LogEntry {
            seq,
            timestamp_unix_ms: 1_700_000_000_000 + seq,
            stream: speedia_engine::LogStream::Stdout,
            line: pad.clone(),
        });
        if state.telemetry.web_client_count() == 0 {
            break;
        }
        if seq % 16 == 0 {
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    let evict_deadline = std::time::Instant::now() + Duration::from_secs(3);
    while state.telemetry.web_client_count() > 0 && std::time::Instant::now() < evict_deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        state.telemetry.web_client_count(),
        0,
        "stalled SSE client whose bounded channel repeatedly fills must be disconnected"
    );

    drop(stalled);
    state.web_panel.stop();
    state.telemetry.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn h4_07_concurrent_controller_lifecycle_and_broadcast_never_deadlock() {
    let (root, state) = make_test_state("h4_07_no_deadlock");
    let st_a = state.clone();
    let st_b = state.clone();
    let st_c = state.clone();

    let t1 = std::thread::spawn(move || {
        for _ in 0..5 {
            let _ = st_a
                .web_panel
                .start_with_config(st_a.clone(), WebPanelConfig::default());
        }
    });
    let t2 = std::thread::spawn(move || {
        for _ in 0..5 {
            let _ = st_b.web_panel.stop();
        }
    });
    let t3 = std::thread::spawn(move || {
        let snap = st_c.manager.snapshot();
        for _ in 0..20 {
            st_c.web_panel.broadcast_engine_status(&snap);
            st_c.web_panel
                .broadcast_profile_changed("builtin:fast", false);
        }
    });

    t1.join().expect("t1 finished without deadlock");
    t2.join().expect("t2 finished without deadlock");
    t3.join().expect("t3 finished without deadlock");

    state.web_panel.stop();
    state.telemetry.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn h6_03_apply_ollama_binary_broadcasts_preferred_engine_and_restart_rejects_mismatch() {
    let (root, state) = make_test_state("h6_03_engine_coherence");
    let bin_dir = root.join("bin");
    std::fs::create_dir_all(&bin_dir).expect("create bin dir");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());

    let fake_llama_bin = bin_dir.join(server_exe_name());
    let fake_llama_src = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("tests")
        .join("fixtures")
        .join("fake_llama_server.rs");
    assert!(
        std::process::Command::new(&rustc)
            .arg(&fake_llama_src)
            .arg("-o")
            .arg(&fake_llama_bin)
            .status()
            .expect("compile fake_llama_server")
            .success(),
        "rustc failed on fake_llama_server.rs"
    );

    let fake_ollama_bin = bin_dir.join(ollama_exe_name());
    std::fs::write(&fake_ollama_bin, b"fake").expect("write fake ollama");

    let llama_port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").expect("free port");
        l.local_addr().expect("addr").port()
    };
    let cfg = speedia_core::engine_config::EngineConfig {
        port: llama_port,
        model_path: PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("tests")
            .join("fixtures")
            .join("small_3b_q4_k_m.gguf")
            .to_string_lossy()
            .into_owned(),
        ..speedia_core::engine_config::EngineConfig::default()
    };
    let mut opts = LifecycleOptions::default();
    opts.system_tuning.dry_run = true;
    state
        .manager
        .start(&fake_llama_bin, cfg, opts)
        .expect("start fake llama");
    let _ = state.manager.stop().expect("stop fake llama");

    let snap = state
        .web_panel
        .start(state.clone(), None)
        .expect("start panel");
    let port = snap.active_port.expect("port");
    let token = extract_token_from_url(snap.url_with_token.as_deref().expect("url"));
    let (cookie, _csrf) = login_and_get_session(port, &token);

    let mut sse = TcpStream::connect(("127.0.0.1", port)).expect("connect sse");
    sse.set_read_timeout(Some(Duration::from_secs(2)))
        .expect("set sse timeout");
    sse.write_all(
        format!(
            "GET /events HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nAccept: text/event-stream\r\n\r\n"
        )
        .as_bytes(),
    )
    .expect("write sse req");
    let mut init_buf = [0u8; 2048];
    let _ = sse.read(&mut init_buf);

    // Selecting Ollama binary must persist Ollama preference AND broadcast preferred_engine_kind="ollama" over SSE.
    speedia_app_lib::apply_ollama_binary_for_state(&state, fake_ollama_bin)
        .expect("apply ollama binary");

    let mut sse_out = String::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while !sse_out.contains("\"preferred_engine_kind\":\"ollama\"")
        && std::time::Instant::now() < deadline
    {
        let mut buf = [0u8; 2048];
        match sse.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => sse_out.push_str(&String::from_utf8_lossy(&buf[..n])),
            Err(_) => break,
        }
    }
    assert!(
        sse_out.contains("\"preferred_engine_kind\":\"ollama\""),
        "apply_ollama_binary_for_state must broadcast preferred_engine_kind=ollama: {sse_out}"
    );

    // Restarting must refuse to relaunch llama.cpp now that Ollama is selected.
    let err = speedia_app_lib::restart_engine_for_state(&state)
        .expect_err("restart must reject engine mismatch");
    assert!(
        err.to_ascii_lowercase().contains("selected engine"),
        "unexpected restart error: {err}"
    );
    assert_eq!(state.manager.snapshot().status, EngineStatus::Stopped);

    drop(sse);
    state.web_panel.stop();
    state.telemetry.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn h4_08_opaque_ids_revalidate_folders_avoid_implicit_register_and_reset_on_rotate() {
    let (root, state) = make_test_state("h4_08_opaque_ids");
    let bin_dir = root.join("bin");
    std::fs::create_dir_all(&bin_dir).expect("create bin dir");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
    let fake_bin = bin_dir.join(server_exe_name());
    let fake_src = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("tests")
        .join("fixtures")
        .join("fake_llama_server.rs");
    assert!(
        std::process::Command::new(&rustc)
            .arg(&fake_src)
            .arg("-o")
            .arg(&fake_bin)
            .status()
            .expect("compile fake_llama_server")
            .success(),
        "rustc failed on fake_llama_server.rs"
    );

    let srv_port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").expect("free port");
        l.local_addr().expect("addr").port()
    };
    let settings = EngineSettings {
        custom_binary_path: Some(fake_bin.clone()),
        selected_engine_id: Some("custom:user".to_owned()),
        port: srv_port,
        system_dry_run: true,
        ..EngineSettings::default()
    };
    save_settings(&state.paths, &settings).expect("save settings");

    let fixtures_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("tests")
        .join("fixtures");
    add_model_folder_for_state(&state, &fixtures_dir).expect("add fixtures folder");

    let snap = state
        .web_panel
        .start(state.clone(), None)
        .expect("start panel");
    let port = snap.active_port.expect("port");
    let token1 = extract_token_from_url(snap.url_with_token.as_deref().expect("url"));
    let (cookie1, csrf1) = login_and_get_session(port, &token1);

    // Fetch valid opaque model_id & profile_id while folder is configured.
    let models_resp = send_raw_http(
        port,
        &format!("GET /api/models HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie1}\r\nConnection: close\r\n\r\n"),
    )
    .expect("get models");
    let models_json: serde_json::Value =
        serde_json::from_str(&models_resp.body).expect("parse models");
    let model_id = models_json["models"][0]["id"]
        .as_str()
        .expect("model id")
        .to_owned();

    let profiles_resp = send_raw_http(
        port,
        &format!("GET /api/profiles HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie1}\r\nConnection: close\r\n\r\n"),
    )
    .expect("get profiles");
    let profiles_json: serde_json::Value =
        serde_json::from_str(&profiles_resp.body).expect("parse profiles");
    let profile_id = profiles_json["profiles"][0]["id"]
        .as_str()
        .expect("profile id")
        .to_owned();

    // Remove the model folder -> cached model_id must be rejected with 400.
    let fixtures_str = fixtures_dir.to_string_lossy().into_owned();
    speedia_app_lib::remove_model_folder_for_state(&state, &fixtures_str)
        .expect("remove fixtures folder");
    let start_body = serde_json::json!({
        "model_id": model_id,
        "profile_id": profile_id,
    })
    .to_string();
    let stale_start = send_raw_http(
        port,
        &format!(
            "POST /api/engine/start HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie1}\r\nOrigin: http://127.0.0.1:{port}\r\nX-SpeedIA-CSRF: {csrf1}\r\nSec-Fetch-Site: same-origin\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{start_body}",
            start_body.len()
        ),
    )
    .expect("stale folder start");
    assert_eq!(
        stale_start.status, 400,
        "removed folder model_id must return 400, got {stale_start:?}"
    );
    assert_eq!(state.manager.snapshot().status, EngineStatus::Stopped);

    // Launch an unindexed model directly -> GET /api/status must return active_model_id: null (no implicit register).
    let unindexed_model = fixtures_dir.join("small_3b_q4_k_m.gguf");
    let cfg = speedia_core::engine_config::EngineConfig {
        port: srv_port,
        model_path: unindexed_model.to_string_lossy().into_owned(),
        ..speedia_core::engine_config::EngineConfig::default()
    };
    let mut opts = LifecycleOptions::default();
    opts.system_tuning.dry_run = true;
    state
        .manager
        .start(&fake_bin, cfg, opts)
        .expect("start unindexed model");
    let status_resp = send_raw_http(
        port,
        &format!("GET /api/status HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie1}\r\nConnection: close\r\n\r\n"),
    )
    .expect("get status");
    let status_json: serde_json::Value =
        serde_json::from_str(&status_resp.body).expect("parse status");
    assert!(
        status_json["active_model_id"].is_null(),
        "unindexed model must not be implicitly registered: {status_json}"
    );
    let _ = state.manager.stop();

    // Re-add folder, rotate token -> previous opaque IDs must no longer be accepted.
    add_model_folder_for_state(&state, &fixtures_dir).expect("re-add fixtures folder");
    let rotated = state.web_panel.rotate_token().expect("rotate token");
    let token2 = extract_token_from_url(rotated.url_with_token.as_deref().expect("url2"));
    let (cookie2, csrf2) = login_and_get_session(port, &token2);
    let old_id_after_rotate = send_raw_http(
        port,
        &format!(
            "POST /api/engine/start HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie2}\r\nOrigin: http://127.0.0.1:{port}\r\nX-SpeedIA-CSRF: {csrf2}\r\nSec-Fetch-Site: same-origin\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{start_body}",
            start_body.len()
        ),
    )
    .expect("old id after rotate");
    assert_eq!(
        old_id_after_rotate.status, 400,
        "old opaque IDs must be invalidated after token rotation: {old_id_after_rotate:?}"
    );

    state.web_panel.stop();
    state.telemetry.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn h4_09_concurrent_settings_writes_and_status_reads_never_quarantine() {
    let (root, state) = make_test_state("h4_09_sync_io");
    let snap = state
        .web_panel
        .start(state.clone(), None)
        .expect("start panel");
    let port = snap.active_port.expect("port");
    let token = extract_token_from_url(snap.url_with_token.as_deref().expect("url"));
    let (cookie, _csrf) = login_and_get_session(port, &token);

    let writer_state = state.clone();
    let writer = std::thread::spawn(move || {
        for i in 0..25u16 {
            let s = EngineSettings {
                port: 18000 + i,
                ..EngineSettings::default()
            };
            let _guard = writer_state
                .settings_io_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            save_settings(&writer_state.paths, &s).expect("save settings");
        }
    });

    let reader = std::thread::spawn(move || {
        for _ in 0..25 {
            let resp = send_raw_http(
                port,
                &format!(
                    "GET /api/status HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n"
                ),
            )
            .expect("get status");
            assert_eq!(resp.status, 200);
        }
    });

    writer.join().expect("writer finished");
    reader.join().expect("reader finished");

    let cfg_entries: Vec<_> = std::fs::read_dir(&state.paths.config_dir)
        .expect("read config_dir")
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        !cfg_entries.iter().any(|name| name.contains(".corrupt.")),
        "synchronized reads/writes must never quarantine engine.json: {cfg_entries:?}"
    );

    state.web_panel.stop();
    state.telemetry.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn h4_10_http_protocol_details_503_405_chunked_query_and_port_80() {
    use http::{HeaderMap, HeaderValue, header};
    use speedia_app_lib::web_panel::security::{validate_host_header, validate_mutating_headers};

    // 1. Port 80 omitted from Host and Origin must be accepted when port == 80.
    let csrf = SecretToken::generate().expect("csrf token");
    let mut port80_headers = HeaderMap::new();
    port80_headers.insert(header::HOST, HeaderValue::from_static("127.0.0.1"));
    port80_headers.insert(header::ORIGIN, HeaderValue::from_static("http://127.0.0.1"));
    port80_headers.insert(
        "x-speedia-csrf",
        HeaderValue::from_str(csrf.expose_secret()).expect("csrf header"),
    );
    assert!(
        validate_host_header(&port80_headers, 80).is_ok(),
        "Host: 127.0.0.1 must be accepted when port == 80"
    );
    assert!(
        validate_mutating_headers(&port80_headers, 80, &csrf).is_ok(),
        "Origin: http://127.0.0.1 must be accepted when port == 80"
    );
    assert!(
        validate_host_header(&port80_headers, 8080).is_err(),
        "Host: 127.0.0.1 must be rejected when port != 80"
    );

    let (root, state) = make_test_state("h4_10_http_details");
    let snap = state
        .web_panel
        .start(state.clone(), None)
        .expect("start panel");
    let port = snap.active_port.expect("port");
    let token = extract_token_from_url(snap.url_with_token.as_deref().expect("url"));
    let (cookie, csrf_session) = login_and_get_session(port, &token);

    // 2. 405 Method Not Allowed must include Content-Type: application/json.
    let m405 = send_raw_http(
        port,
        &format!(
            "POST /api/status HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nOrigin: http://127.0.0.1:{port}\r\nX-SpeedIA-CSRF: {csrf_session}\r\nSec-Fetch-Site: same-origin\r\nConnection: close\r\n\r\n"
        ),
    )
    .expect("405 request");
    assert_eq!(m405.status, 405);
    let ct_405 = m405.header("content-type").unwrap_or("");
    assert!(
        ct_405.to_ascii_lowercase().starts_with("application/json"),
        "405 response must declare application/json Content-Type, got: {m405:?}"
    );

    // 3. Authenticated GET /?ref=test (no `t=` param) must return 200 without counting as auth failure.
    let q_ok = send_raw_http(
        port,
        &format!(
            "GET /?ref=test HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n"
        ),
    )
    .expect("GET /?ref=test");
    assert_eq!(
        q_ok.status, 200,
        "authenticated GET /?ref=test must return 200, got: {q_ok:?}"
    );

    // 4. Malformed chunked body -> 400 Bad Request; oversized chunked body -> 413 Payload Too Large.
    let malformed_chunked = send_raw_http(
        port,
        &format!(
            "POST /api/engine/stop HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nOrigin: http://127.0.0.1:{port}\r\nX-SpeedIA-CSRF: {csrf_session}\r\nSec-Fetch-Site: same-origin\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\nZZZ\r\n{{}}\r\n0\r\n\r\n"
        ),
    )
    .expect("malformed chunked request");
    assert_eq!(
        malformed_chunked.status, 400,
        "malformed chunked body must return 400, got: {malformed_chunked:?}"
    );

    let big_chunk_size = 16 * 1024 + 64;
    let big_payload = "a".repeat(big_chunk_size);
    let oversized_chunked = send_raw_http(
        port,
        &format!(
            "POST /api/engine/stop HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nOrigin: http://127.0.0.1:{port}\r\nX-SpeedIA-CSRF: {csrf_session}\r\nSec-Fetch-Site: same-origin\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{big_chunk_size:x}\r\n{big_payload}\r\n0\r\n\r\n"
        ),
    )
    .expect("oversized chunked request");
    assert_eq!(
        oversized_chunked.status, 413,
        "oversized chunked body must return 413, got: {oversized_chunked:?}"
    );

    // 5. Raw 503 response on connection saturation must carry all 5 security headers + JSON Content-Type.
    let mut held_sockets = Vec::new();
    for _ in 0..8 {
        let mut s = TcpStream::connect(("127.0.0.1", port)).expect("open held conn");
        s.write_all(b"GET /api/status HTTP/1.1\r\n")
            .expect("write partial line");
        held_sockets.push(s);
    }
    std::thread::sleep(Duration::from_millis(80));
    let r503 = send_raw_http(
        port,
        &format!("GET /api/status HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
    )
    .expect("503 response");
    assert_eq!(r503.status, 503);
    assert_eq!(r503.header("cache-control"), Some("no-store"));
    assert_eq!(r503.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(r503.header("x-frame-options"), Some("DENY"));
    assert_eq!(r503.header("referrer-policy"), Some("no-referrer"));
    assert_eq!(r503.header("content-security-policy"), Some(WEB_PANEL_CSP));
    assert!(
        r503.header("content-type")
            .unwrap_or("")
            .to_ascii_lowercase()
            .starts_with("application/json"),
        "503 response must include JSON Content-Type: {r503:?}"
    );
    for s in held_sockets {
        let _ = s.shutdown(Shutdown::Both);
    }

    state.web_panel.stop();
    state.telemetry.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn h6_07_profiles_api_exposes_speed_source_and_partial_cache() {
    let (root, state) = make_test_state("h6_07_speed_source");
    let snap = state
        .web_panel
        .start(state.clone(), None)
        .expect("start panel");
    let port = snap.active_port.expect("port");
    let token = extract_token_from_url(snap.url_with_token.as_deref().expect("url"));
    let (cookie, _csrf) = login_and_get_session(port, &token);

    let resp = send_raw_http(
        port,
        &format!(
            "GET /api/profiles HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n"
        ),
    )
    .expect("get profiles");
    assert_eq!(resp.status, 200);
    let json: serde_json::Value = serde_json::from_str(&resp.body).expect("parse profiles json");
    assert!(
        json.get("partial_cache").is_none(),
        "partial_cache must be omitted when None: {json}"
    );
    let first = &json["profiles"][0];
    assert_eq!(
        first["speed_source"].as_str(),
        Some("none"),
        "profile without benchmark must report speed_source='none': {first}"
    );

    // Seed custom profiles with measured and estimated benchmarks.
    let mut store = speedia_core::profile::ProfileStore::default();
    let custom_cfg = speedia_core::engine_config::EngineConfig::default();
    let custom = speedia_core::profile::Profile {
        schema: speedia_core::profile::PROFILE_SCHEMA_V1.to_owned(),
        id: "custom:measured-demo".to_owned(),
        name: "Measured Demo".to_owned(),
        goal: speedia_core::OptimizationGoal::Fast,
        builtin: false,
        description: None,
        config: custom_cfg.clone(),
        bench_result: Some(speedia_core::profile::BenchResult {
            schema: speedia_core::profile::BENCH_RESULT_SCHEMA_V1.to_owned(),
            config: custom_cfg.clone(),
            pp_tokens_per_sec: 310.0,
            tg_tokens_per_sec: 42.5,
            repetitions: 3,
            power_state: None,
            engine_version: None,
            is_estimated: false,
        }),
        updated_at_unix_ms: 1,
    };
    store.upsert_custom(custom).expect("insert custom");
    let est_custom = speedia_core::profile::Profile {
        schema: speedia_core::profile::PROFILE_SCHEMA_V1.to_owned(),
        id: "custom:estimated-demo".to_owned(),
        name: "Estimated Demo".to_owned(),
        goal: speedia_core::OptimizationGoal::LongContext,
        builtin: false,
        description: None,
        config: custom_cfg.clone(),
        bench_result: Some(speedia_core::profile::BenchResult {
            schema: speedia_core::profile::BENCH_RESULT_SCHEMA_V1.to_owned(),
            config: custom_cfg,
            pp_tokens_per_sec: 180.0,
            tg_tokens_per_sec: 24.5,
            repetitions: 1,
            power_state: None,
            engine_version: None,
            is_estimated: true,
        }),
        updated_at_unix_ms: 2,
    };
    store.upsert_custom(est_custom).expect("insert estimated");
    store
        .save_to_path(&state.paths.config_dir.join("profiles.json"))
        .expect("save profiles");

    let resp2 = send_raw_http(
        port,
        &format!(
            "GET /api/profiles HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n"
        ),
    )
    .expect("get profiles 2");
    assert_eq!(resp2.status, 200);
    let json2: serde_json::Value = serde_json::from_str(&resp2.body).expect("parse profiles 2");
    let profiles = json2["profiles"].as_array().expect("profiles array");
    let measured = profiles
        .iter()
        .find(|p| p["name"] == "Measured Demo")
        .expect("measured profile");
    assert_eq!(measured["speed_source"].as_str(), Some("measured"));
    let estimated = profiles
        .iter()
        .find(|p| p["name"] == "Estimated Demo")
        .expect("estimated profile");
    assert_eq!(estimated["speed_source"].as_str(), Some("estimated"));

    state.web_panel.stop();
    state.telemetry.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn spd_06_expired_cookie_burst_clears_cookie_and_never_locks_out_token_handshake() {
    let (root, state) = make_test_state("spd_06_cookie_burst");
    let cfg = WebPanelConfig {
        auth_max_failures: 5,
        auth_window: Duration::from_secs(60),
        auth_lockout: Duration::from_secs(60),
        ..WebPanelConfig::default()
    };
    let snap = state
        .web_panel
        .start_with_config(state.clone(), cfg)
        .expect("start panel");
    let port = snap.active_port.expect("port");
    let token = extract_token_from_url(snap.url_with_token.as_deref().expect("url"));

    // Simulate a 6-request parallel reload burst with a stale/revoked cookie.
    for _ in 0..6 {
        let resp = send_raw_http(
            port,
            &format!(
                "GET /api/status HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: speedia_session=expiredtoken\r\nConnection: close\r\n\r\n"
            ),
        )
        .expect("stale cookie request");
        assert_eq!(resp.status, 401);
        let set_cookie = resp
            .header("set-cookie")
            .expect("stale cookie must emit Set-Cookie clearing header");
        assert!(
            set_cookie.contains("Max-Age=0"),
            "expected Max-Age=0 in Set-Cookie, got: {set_cookie}"
        );
    }

    // A fresh valid token link MUST still succeed immediately (never 429).
    let (_cookie, _csrf) = login_and_get_session(port, &token);

    // Even exhausting the cookie limiter (>20 bad cookies) must not block a fresh token handshake.
    for _ in 0..20 {
        let _ = send_raw_http(
            port,
            &format!(
                "GET /api/status HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: speedia_session=bad\r\nConnection: close\r\n\r\n"
            ),
        )
        .expect("bad cookie");
    }
    let throttled = send_raw_http(
        port,
        &format!(
            "GET /api/status HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: speedia_session=bad\r\nConnection: close\r\n\r\n"
        ),
    )
    .expect("cookie limiter throttled");
    assert_eq!(throttled.status, 429);
    assert!(
        throttled
            .header("set-cookie")
            .is_some_and(|v| v.contains("Max-Age=0"))
    );

    let new_link = state
        .web_panel
        .generate_access_link()
        .expect("generate access link");
    let token2 = extract_token_from_url(new_link.url_with_token.as_deref().expect("url2"));
    let (_cookie2, _csrf2) = login_and_get_session(port, &token2);

    state.web_panel.stop();
    state.telemetry.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn spd_02_chat_proxy_authenticates_injects_bearer_strips_cookie_and_cors_and_redacts_paths() {
    let (root, state) = make_test_state("spd_02_chat_proxy");
    let fake_src = root.join("mock_chat_srv.rs");
    let fake_bin = root.join(server_exe_name());
    let key_file = root.join("captured_key.txt");
    let cookie_flag = root.join("saw_cookie.flag");
    std::fs::write(
        &fake_src,
        r##"
use std::io::{Read, Write};
use std::net::TcpListener;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--version") {
        println!("version: 13090 (mockchat)");
        return;
    }
    if args.iter().any(|a| a == "--help") {
        println!("  --host HOST\n  --port PORT\n  -m, --model FNAME\n  --api-key KEY");
        return;
    }
    let mut host = "127.0.0.1".to_owned();
    let mut port: u16 = 8080;
    let mut api_key = String::new();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--host" if i + 1 < args.len() => { host = args[i + 1].clone(); i += 2; }
            "--port" if i + 1 < args.len() => { port = args[i + 1].parse().unwrap_or(8080); i += 2; }
            "--api-key" if i + 1 < args.len() => { api_key = args[i + 1].clone(); i += 2; }
            _ => i += 1,
        }
    }
    if let Ok(path) = std::env::var("SPEEDIA_TEST_KEY_FILE") {
        let _ = std::fs::write(path, &api_key);
    }
    let listener = TcpListener::bind((host.as_str(), port)).expect("bind");
    for mut stream in listener.incoming().flatten() {
        let mut buf = [0u8; 8192];
        let n = stream.read(&mut buf).unwrap_or(0);
        if n == 0 { continue; }
        let req = String::from_utf8_lossy(&buf[..n]);
        let first = req.lines().next().unwrap_or("");
        if first.starts_with("GET /health") {
            let b = r#"{"status":"ok"}"#;
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", b.len(), b);
            continue;
        }
        let has_cookie = req.lines().any(|l| l.to_ascii_lowercase().starts_with("cookie:"));
        if has_cookie {
            if let Ok(flag) = std::env::var("SPEEDIA_TEST_COOKIE_FLAG") {
                let _ = std::fs::write(flag, "1");
            }
        }
        let auth_ok = req.lines().any(|l| {
            let low = l.to_ascii_lowercase();
            low.starts_with("authorization:")
                && l.split_once(':').is_some_and(|(_, v)| v.trim() == format!("Bearer {api_key}"))
        });
        if !auth_ok {
            let b = r#"{"error":"unauthorized"}"#;
            let _ = write!(stream, "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", b.len(), b);
            continue;
        }
        if first.starts_with("GET /v1/models") {
            let b = r#"{"data":[{"id":"C:\\Users\\Alice\\secret.gguf"}]}"#;
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nServer: llama.cpp\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Credentials: true\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                b.len(),
                b
            );
        } else if first.starts_with("GET / ") {
            let b = "<html><head><title>Chat</title></head><body><script src=\"/app.js\"></script></body></html>";
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nServer: llama.cpp\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                b.len(),
                b
            );
        } else if first.starts_with("POST /v1/chat/completions") {
            let b = "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\ndata: [DONE]\n\n";
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nServer: llama.cpp\r\nAccess-Control-Allow-Origin: *\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                b.len(),
                b
            );
        } else {
            let b = r#"{"error":"not found"}"#;
            let _ = write!(stream, "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", b.len(), b);
        }
    }
}
"##,
    )
    .expect("write mock src");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
    let status = std::process::Command::new(rustc)
        .arg(&fake_src)
        .arg("-o")
        .arg(&fake_bin)
        .status()
        .expect("compile mock_chat_srv");
    assert!(status.success(), "mock_chat_srv failed to compile");

    let mut cfg = speedia_core::engine_config::EngineConfig::new("demo.gguf");
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("ephemeral port");
    let engine_port = listener.local_addr().expect("addr").port();
    drop(listener);
    cfg.port = engine_port;

    // SAFETY: test-local env vars for the child binary.
    unsafe {
        std::env::set_var("SPEEDIA_TEST_KEY_FILE", &key_file);
        std::env::set_var("SPEEDIA_TEST_COOKIE_FLAG", &cookie_flag);
    }
    let started = state
        .manager
        .start(
            &fake_bin,
            cfg,
            LifecycleOptions {
                require_api_key: true,
                ..LifecycleOptions::default()
            },
        )
        .expect("start mock llama-server");
    unsafe {
        std::env::remove_var("SPEEDIA_TEST_KEY_FILE");
        std::env::remove_var("SPEEDIA_TEST_COOKIE_FLAG");
    }
    assert!(started.api_key_protected);

    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        if matches!(
            state.manager.snapshot().status,
            EngineStatus::Running { .. }
        ) {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(matches!(
        state.manager.snapshot().status,
        EngineStatus::Running { .. }
    ));
    let api_key = state.manager.active_api_key().expect("active api key");
    assert_eq!(
        std::fs::read_to_string(&key_file).expect("read captured api key"),
        api_key
    );

    // Direct call to mock engine without Bearer MUST be 401.
    let direct_unauth = send_raw_http(
        engine_port,
        &format!(
            "GET /v1/models HTTP/1.1\r\nHost: 127.0.0.1:{engine_port}\r\nConnection: close\r\n\r\n"
        ),
    )
    .expect("direct unauth");
    assert_eq!(direct_unauth.status, 401);

    let panel_snap = state
        .web_panel
        .start(state.clone(), None)
        .expect("start web panel");
    let panel_port = panel_snap.active_port.expect("panel port");

    // 1. Unauthenticated /chat/v1/models -> 401.
    let unauth_proxy = send_raw_http(
        panel_port,
        &format!("GET /chat/v1/models HTTP/1.1\r\nHost: 127.0.0.1:{panel_port}\r\nConnection: close\r\n\r\n"),
    )
    .expect("unauth proxy");
    assert_eq!(unauth_proxy.status, 401);

    // 2. One-time chat link redirects to /chat/ and establishes cookie.
    let chat_link = state.web_panel.generate_chat_link().expect("chat link");
    let token_q = chat_link.split('?').nth(1).expect("query");
    let handshake = send_raw_http(
        panel_port,
        &format!(
            "GET /?{token_q} HTTP/1.1\r\nHost: 127.0.0.1:{panel_port}\r\nConnection: close\r\n\r\n"
        ),
    )
    .expect("chat handshake");
    assert_eq!(handshake.status, 302);
    assert_eq!(handshake.header("location"), Some("/chat/"));
    let cookie = handshake
        .header("set-cookie")
        .expect("set-cookie")
        .split(';')
        .next()
        .expect("cookie pair")
        .trim()
        .to_owned();

    // 3. Authenticated GET /chat/v1/models injects Bearer, strips Cookie & CORS & Server, redacts paths.
    let models_resp = send_raw_http(
        panel_port,
        &format!(
            "GET /chat/v1/models HTTP/1.1\r\nHost: 127.0.0.1:{panel_port}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n"
        ),
    )
    .expect("proxied models");
    assert_eq!(models_resp.status, 200, "models resp: {models_resp:?}");
    assert!(
        !models_resp.has_any_cors_header(),
        "CORS headers must be stripped"
    );
    assert!(
        models_resp.header("server").is_none(),
        "Server header must be stripped"
    );
    assert!(
        !models_resp.body.contains("Alice"),
        "local path leaked: {}",
        models_resp.body
    );
    assert!(!models_resp.body.contains(&api_key), "API key leaked!");
    assert!(
        !cookie_flag.exists(),
        "session cookie must NOT be forwarded to llama-server!"
    );

    // 4. GET /chat/ rewrites HTML with <base href="/chat/"> and /chat/ prefix.
    let html_resp = send_raw_http(
        panel_port,
        &format!(
            "GET /chat/ HTTP/1.1\r\nHost: 127.0.0.1:{panel_port}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n"
        ),
    )
    .expect("proxied html");
    assert_eq!(html_resp.status, 200);
    assert!(html_resp.body.contains("<base href=\"/chat/\">"));
    assert!(html_resp.body.contains("src=\"/chat/app.js\""));
    assert!(!html_resp.has_any_cors_header());

    // 5. Cross-origin POST /chat/v1/chat/completions is rejected with 403.
    let evil_post = send_raw_http(
        panel_port,
        &format!(
            "POST /chat/v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1:{panel_port}\r\nCookie: {cookie}\r\nOrigin: https://evil.example\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
        ),
    )
    .expect("evil post");
    assert_eq!(evil_post.status, 403);

    // 6. Same-origin POST /chat/v1/chat/completions streams SSE cleanly.
    let ok_post = send_raw_http(
        panel_port,
        &format!(
            "POST /chat/v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1:{panel_port}\r\nCookie: {cookie}\r\nOrigin: http://127.0.0.1:{panel_port}\r\nSec-Fetch-Site: same-origin\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
        ),
    )
    .expect("ok post");
    assert_eq!(ok_post.status, 200, "ok post: {ok_post:?}");
    assert!(ok_post.body.contains("[DONE]"));
    assert!(!ok_post.has_any_cors_header());

    let _ = state.manager.stop();
    state.web_panel.stop();
    state.telemetry.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn d22_web_panel_does_not_expose_bench_report_endpoints() {
    let (root, state) = make_test_state("d22_bench_report");
    let status = configure_web_panel_for_state(&state, true, None).expect("start local web panel");
    let port = status.active_port.expect("active port");
    let token = extract_token_from_url(status.url_with_token.as_deref().expect("token url"));
    let (cookie, csrf) = login_and_get_session(port, &token);

    for (method, path) in [
        ("GET", "/api/bench-report"),
        ("POST", "/api/bench-report/export"),
        ("POST", "/api/bench-report/import"),
        ("POST", "/api/tuner/export"),
    ] {
        let extra = if method == "POST" {
            format!(
                "Origin: http://127.0.0.1:{port}\r\nX-SpeedIA-CSRF: {csrf}\r\nContent-Type: application/json\r\nContent-Length: 2\r\n"
            )
        } else {
            String::new()
        };
        let body = if method == "POST" { "{}" } else { "" };
        let resp = send_raw_http(
            port,
            &format!(
                "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\n{extra}Connection: close\r\n\r\n{body}"
            ),
        )
        .expect("send request");
        assert_eq!(
            resp.status, 404,
            "D22 violation: {method} {path} must return 404, got {}",
            resp.status
        );
    }

    state.web_panel.stop();
    state.telemetry.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}
