//! Hardened HTTP/1.1 + SSE local web panel server built on `hyper` (Decisions D21–D30).

mod chat_proxy;
mod handlers;
mod http_io;
mod opaque_ids;
mod sanitize;
mod sessions;
mod state;
#[cfg(test)]
mod tests;

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http::{Method, Request, Response, StatusCode, header};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio::sync::{Semaphore, broadcast, watch};

use crate::AppEngineState;
use crate::web_panel::assets::lookup_embedded_asset;
use crate::web_panel::security::{
    DEFAULT_BODY_READ_TIMEOUT, DEFAULT_HEADER_READ_TIMEOUT, DEFAULT_WRITE_TIMEOUT,
    MAX_CONCURRENT_CONNECTIONS, MAX_HEADER_BYTES, MAX_HEADERS_COUNT, SESSION_ABSOLUTE_TTL,
    SecretToken, WEB_PANEL_BIND_HOST, apply_security_headers,
    collect_redaction_roots_with_settings, query_has_token_param, validate_bind_host,
    validate_chat_proxy_mutating_headers, validate_fetch_site_before_auth, validate_host_header,
    validate_mutating_headers, validate_same_origin_fetch_site,
};

use self::chat_proxy::handle_chat_proxy;
use self::handlers::{
    handle_get_logs, handle_get_models, handle_get_profiles, handle_get_session, handle_get_status,
    handle_post_engine_start, handle_post_engine_stop, handle_sse_events,
};
use self::http_io::{
    PanelBody, TimedTcpStream, empty_response, json_error_response, json_ok_response,
    method_not_allowed, raw_service_unavailable_response,
};
use self::opaque_ids::OpaqueIdRegistry;
use self::sessions::{SessionStore, authenticate_cookie, handle_token_handshake};
pub(crate) use self::state::SharedServerState;

const MAX_WEB_LOG_LINES: usize = 200;
const MAX_WEB_LOG_LINE_BYTES: usize = 4 * 1024;
const MAX_WEB_LOGS_TOTAL_BYTES: usize = 256 * 1024;
const WEB_LOG_TRUNCATION_SUFFIX: &str = "… [truncated]";
const MAX_CONCURRENT_503_REJECTS: usize = 16;
const MAX_SSE_CONSECUTIVE_FULL_DROPS: u8 = 3;
const SSE_CHANNEL_CAPACITY: usize = 32;
const SSE_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);
const RUNTIME_SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(500);
const MAX_CHAT_PROXY_STREAMS: usize = 4;
const MAX_CHAT_PROXY_REQUEST_BYTES: usize = 4 * 1024 * 1024;
const MAX_CHAT_PROXY_JSON_REDACT_BYTES: usize = 1024 * 1024;
const MAX_CHAT_PROXY_HTML_BYTES: usize = 4 * 1024 * 1024;

/// Runtime configuration for launching [`WebPanelServer`].
#[derive(Debug, Clone)]
pub struct WebPanelConfig {
    pub bind_host: String,
    pub port: Option<u16>,
    pub header_read_timeout: Duration,
    pub body_read_timeout: Duration,
    pub write_timeout: Duration,
    pub max_concurrent_connections: usize,
    pub auth_max_failures: usize,
    pub auth_window: Duration,
    pub auth_lockout: Duration,
    pub session_ttl: Duration,
}

impl Default for WebPanelConfig {
    fn default() -> Self {
        Self {
            bind_host: WEB_PANEL_BIND_HOST.to_owned(),
            port: None,
            header_read_timeout: DEFAULT_HEADER_READ_TIMEOUT,
            body_read_timeout: DEFAULT_BODY_READ_TIMEOUT,
            write_timeout: DEFAULT_WRITE_TIMEOUT,
            max_concurrent_connections: MAX_CONCURRENT_CONNECTIONS,
            auth_max_failures: crate::web_panel::security::MAX_AUTH_FAILURES_PER_MINUTE,
            auth_window: crate::web_panel::security::AUTH_FAILURE_WINDOW,
            auth_lockout: crate::web_panel::security::AUTH_LOCKOUT_DURATION,
            session_ttl: SESSION_ABSOLUTE_TTL,
        }
    }
}

/// Running local web panel HTTP server instance bound strictly to `127.0.0.1`.
pub(crate) struct RunningWebPanel {
    pub shared: Arc<SharedServerState>,
    shutdown_tx: watch::Sender<bool>,
    thread_handle: Option<std::thread::JoinHandle<()>>,
}

impl RunningWebPanel {
    pub fn start(app_state: AppEngineState, config: WebPanelConfig) -> Result<Self, String> {
        let ipv4 = validate_bind_host(&config.bind_host)?;
        let requested_port = config.port.unwrap_or(0);
        let bind_addr = SocketAddr::from((ipv4, requested_port));
        let std_listener = std::net::TcpListener::bind(bind_addr)
            .map_err(|err| format!("Could not bind local web panel on {bind_addr}: {err}"))?;
        std_listener
            .set_nonblocking(true)
            .map_err(|err| format!("Failed to set web panel socket non-blocking: {err}"))?;
        let actual_port = std_listener
            .local_addr()
            .map_err(|err| format!("Failed to read bound web panel port: {err}"))?
            .port();

        let access_token = SecretToken::generate()?;
        let opaque_ids = OpaqueIdRegistry::new()?;
        let (sse_tx, _) = broadcast::channel(64);
        let (generation_tx, _) = watch::channel(0u64);
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

        let initial_settings = app_state.load_settings_synchronized();
        let redaction_roots =
            collect_redaction_roots_with_settings(&app_state.paths, &initial_settings);
        let proxy_client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .build()
            .map_err(|err| format!("Failed to initialize chat proxy HTTP client: {err}"))?;
        let shared = Arc::new(SharedServerState {
            app_state,
            port: actual_port,
            body_read_timeout: config.body_read_timeout,
            redaction_roots: Mutex::new(redaction_roots),
            sessions: Mutex::new(SessionStore::new(
                access_token,
                config.auth_max_failures,
                config.auth_window,
                config.auth_lockout,
                config.session_ttl,
            )),
            opaque_ids: Mutex::new(opaque_ids),
            blocking_cancel: Arc::new(AtomicBool::new(false)),
            model_scan_gate: Arc::new(Semaphore::new(1)),
            chat_proxy_gate: Arc::new(Semaphore::new(MAX_CHAT_PROXY_STREAMS)),
            proxy_client,
            sse_clients: AtomicUsize::new(0),
            sse_tx,
            generation_tx,
        });

        let shared_for_thread = Arc::clone(&shared);
        let max_conns = config.max_concurrent_connections.max(1);
        let header_timeout = config.header_read_timeout;
        let write_timeout = config.write_timeout;

        let thread_handle = std::thread::Builder::new()
            .name("speedia-web-panel".to_owned())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_io()
                    .enable_time()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(err) => {
                        tracing::error!("Failed to create web panel runtime: {err}");
                        return;
                    }
                };

                rt.block_on(async move {
                    let listener = match TcpListener::from_std(std_listener) {
                        Ok(l) => l,
                        Err(err) => {
                            tracing::error!("Failed to adopt web panel TCP listener: {err}");
                            return;
                        }
                    };
                    let conn_limit = Arc::new(Semaphore::new(max_conns));
                    let reject_limit = Arc::new(Semaphore::new(MAX_CONCURRENT_503_REJECTS));
                    let raw_503_bytes: Arc<[u8]> = Arc::from(raw_service_unavailable_response());
                    let mut conn_shutdown_rx = shutdown_rx.clone();

                    loop {
                        tokio::select! {
                            biased;
                            _ = shutdown_rx.changed() => {
                                if *shutdown_rx.borrow() {
                                    break;
                                }
                            }
                            accept_res = listener.accept() => {
                                let (mut stream, _peer) = match accept_res {
                                    Ok(pair) => pair,
                                    Err(err) => {
                                        tracing::debug!("Web panel accept error: {err}");
                                        continue;
                                    }
                                };
                                let Ok(permit) = Arc::clone(&conn_limit).try_acquire_owned() else {
                                    // Connection limit reached (Decision D27): reject immediately with bounded concurrency.
                                    if let Ok(reject_permit) = Arc::clone(&reject_limit).try_acquire_owned() {
                                        let resp_bytes = Arc::clone(&raw_503_bytes);
                                        tokio::spawn(async move {
                                            let _rp = reject_permit;
                                            let _ = tokio::time::timeout(
                                                Duration::from_millis(250),
                                                stream.write_all(&resp_bytes),
                                            ).await;
                                            let _ = stream.shutdown().await;
                                        });
                                    } else {
                                        drop(stream);
                                    }
                                    continue;
                                };

                                let shared_conn = Arc::clone(&shared_for_thread);
                                let mut stop_rx = conn_shutdown_rx.clone();
                                tokio::spawn(async move {
                                    let _permit = permit;
                                    let _ = stream.set_nodelay(true);
                                    let io = TokioIo::new(TimedTcpStream::new(stream, write_timeout));
                                    let service = service_fn(move |req: Request<Incoming>| {
                                        let s = Arc::clone(&shared_conn);
                                        async move { Ok::<_, Infallible>(handle_request(req, s).await) }
                                    });

                                    let mut builder = http1::Builder::new();
                                    builder
                                        .keep_alive(false)
                                        .max_headers(MAX_HEADERS_COUNT)
                                        .max_header_size(MAX_HEADER_BYTES)
                                        .max_buf_size(MAX_HEADER_BYTES)
                                        .timer(TokioTimer::new())
                                        .header_read_timeout(header_timeout);

                                    let conn = builder.serve_connection(io, service);
                                    tokio::pin!(conn);
                                    tokio::select! {
                                        _ = &mut conn => {}
                                        _ = stop_rx.changed() => {
                                            conn.as_mut().graceful_shutdown();
                                            let _ = tokio::time::timeout(Duration::from_millis(300), &mut conn).await;
                                        }
                                    }
                                });
                            }
                        }
                    }

                    // Signal all active SSE streams to disconnect immediately.
                    let next_gen = shared_for_thread.generation_tx.borrow().wrapping_add(1);
                    let _ = shared_for_thread.generation_tx.send(next_gen);
                    let _ = &mut conn_shutdown_rx;
                });
                // Bound blocking task shutdown wait so a slow disk scan never hangs app exit (H4-07).
                rt.shutdown_timeout(RUNTIME_SHUTDOWN_TIMEOUT);
            })
            .map_err(|err| format!("Failed to spawn local web panel server thread: {err}"))?;

        Ok(Self {
            shared,
            shutdown_tx,
            thread_handle: Some(thread_handle),
        })
    }

    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        self.shared.blocking_cancel.store(true, Ordering::SeqCst);
        let next_gen = self.shared.generation_tx.borrow().wrapping_add(1);
        let _ = self.shared.generation_tx.send(next_gen);
        let _ = self.shutdown_tx.send(true);
        if let Some(handle) = self.thread_handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for RunningWebPanel {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

async fn handle_request(
    req: Request<Incoming>,
    shared: Arc<SharedServerState>,
) -> Response<PanelBody> {
    // 1. Always enforce strict Host == 127.0.0.1:<port> BEFORE auth, routing, or body reads (Decision D26).
    if validate_host_header(req.headers(), shared.port).is_err() {
        return json_error_response(StatusCode::FORBIDDEN, "Forbidden host header.");
    }

    let method = req.method().clone();
    let raw_path = req.uri().path().to_owned();
    let raw_query = req.uri().query().map(str::to_owned);
    let is_handshake = raw_path == "/" && query_has_token_param(raw_query.as_deref());
    let is_top_level_root = raw_path == "/" && method == Method::GET;
    let is_chat_entry = (raw_path == "/chat" || raw_path == "/chat/") && method == Method::GET;
    let is_chat_proxy = raw_path == "/chat" || raw_path.starts_with("/chat/");

    // 1b. Reject non-same-origin requests BEFORE authentication without counting against the rate limiter (Decisions D39 & D41).
    let fetch_site_res = if is_top_level_root || is_handshake || is_chat_entry {
        validate_fetch_site_before_auth(req.headers(), is_handshake)
    } else {
        validate_same_origin_fetch_site(req.headers())
    };
    if fetch_site_res.is_err() {
        return json_error_response(StatusCode::FORBIDDEN, "Cross-site request rejected.");
    }

    // 2. One-time token handshake on `GET /?t=<token>[&next=chat]` (Decision D25 / SPD-02).
    if is_handshake {
        if method != Method::GET {
            return method_not_allowed("GET");
        }
        return handle_token_handshake(raw_query.as_deref(), &shared);
    }

    // 3. Authenticate every other request via `HttpOnly` session cookie (Decision D25).
    let session = match authenticate_cookie(req.headers(), &shared) {
        Ok(sess) => sess,
        Err(resp) => return resp,
    };

    // 3b. Authenticated same-origin `/chat/` reverse proxy to loopback `llama-server` (SPD-02).
    if is_chat_proxy {
        if raw_path == "/chat" {
            if method != Method::GET && method != Method::HEAD {
                return method_not_allowed("GET, HEAD");
            }
            return apply_security_headers(
                Response::builder()
                    .status(StatusCode::FOUND)
                    .header(header::LOCATION, "/chat/"),
            )
            .body(PanelBody::Full(Full::new(Bytes::new())))
            .unwrap_or_else(|_| empty_response(StatusCode::INTERNAL_SERVER_ERROR));
        }
        if method != Method::GET
            && method != Method::HEAD
            && validate_chat_proxy_mutating_headers(req.headers(), shared.port).is_err()
        {
            return json_error_response(StatusCode::FORBIDDEN, "CSRF or Origin validation failed.");
        }
        return handle_chat_proxy(req, &raw_path, raw_query.as_deref(), shared, session).await;
    }

    // 4. Validate CSRF/Origin/Sec-Fetch-Site headers on ANY non-GET/HEAD request BEFORE reading any body (Decision D26).
    if method != Method::GET
        && method != Method::HEAD
        && validate_mutating_headers(req.headers(), shared.port, &session.csrf_token).is_err()
    {
        return json_error_response(StatusCode::FORBIDDEN, "CSRF or Origin validation failed.");
    }

    // 5. Strictly closed route allowlist (Decisions D21 & D22).
    match raw_path.as_str() {
        "/api/session" => {
            if method != Method::GET {
                return method_not_allowed("GET");
            }
            handle_get_session(shared, session).await
        }
        "/api/status" => {
            if method != Method::GET {
                return method_not_allowed("GET");
            }
            handle_get_status(shared).await
        }
        "/api/telemetry" => {
            if method != Method::GET {
                return method_not_allowed("GET");
            }
            let snap = shared.app_state.telemetry.snapshot();
            json_ok_response(&shared.sanitize_telemetry_snapshot(&snap))
        }
        "/api/models" => {
            if method != Method::GET {
                return method_not_allowed("GET");
            }
            handle_get_models(shared).await
        }
        "/api/profiles" => {
            if method != Method::GET {
                return method_not_allowed("GET");
            }
            handle_get_profiles(shared).await
        }
        "/api/logs" => {
            if method != Method::GET {
                return method_not_allowed("GET");
            }
            handle_get_logs(shared).await
        }
        "/events" => {
            if method != Method::GET {
                return method_not_allowed("GET");
            }
            handle_sse_events(shared, session).await
        }
        "/api/engine/start" => {
            if method != Method::POST {
                return method_not_allowed("POST");
            }
            handle_post_engine_start(req, shared).await
        }
        "/api/engine/stop" => {
            if method != Method::POST {
                return method_not_allowed("POST");
            }
            handle_post_engine_stop(req, shared).await
        }
        _ => {
            if let Some((mime, bytes)) = lookup_embedded_asset(&raw_path) {
                if method != Method::GET && method != Method::HEAD {
                    return method_not_allowed("GET, HEAD");
                }
                let body = if method == Method::HEAD {
                    Bytes::new()
                } else {
                    Bytes::from_static(bytes)
                };
                apply_security_headers(
                    Response::builder()
                        .status(StatusCode::OK)
                        .header(header::CONTENT_TYPE, mime),
                )
                .body(PanelBody::Full(Full::new(body)))
                .unwrap_or_else(|_| empty_response(StatusCode::INTERNAL_SERVER_ERROR))
            } else {
                json_error_response(StatusCode::NOT_FOUND, "Not found.")
            }
        }
    }
}
