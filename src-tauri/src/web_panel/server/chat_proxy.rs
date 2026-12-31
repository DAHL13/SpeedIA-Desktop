use std::convert::Infallible;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http::{HeaderValue, Method, Request, Response, StatusCode, header};
use http_body::{Body, Frame};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use speedia_engine::{EngineKind, EngineStatus};
use tokio::sync::mpsc;

use crate::web_panel::security::apply_chat_proxy_security_headers;

use super::http_io::{PanelBody, empty_response, json_error_response, method_not_allowed};
use super::sessions::WebSession;
use super::state::SharedServerState;
use super::{
    MAX_CHAT_PROXY_HTML_BYTES, MAX_CHAT_PROXY_JSON_REDACT_BYTES, MAX_CHAT_PROXY_REQUEST_BYTES,
};

/// Streaming proxy body backed by a bounded `mpsc` channel.
struct ProxyStreamGuard {
    _permit: tokio::sync::OwnedSemaphorePermit,
}

fn is_safe_proxy_subpath(subpath: &str) -> bool {
    if subpath.is_empty() || !subpath.starts_with('/') || subpath.len() > 512 {
        return false;
    }
    if subpath.contains("..")
        || subpath.contains('\\')
        || subpath.contains('\0')
        || subpath.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return false;
    }
    true
}

fn strict_loopback_base_url(endpoint: &str) -> Option<String> {
    let trimmed = endpoint.trim().trim_end_matches('/');
    let port_str = trimmed.strip_prefix("http://127.0.0.1:")?;
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port: u16 = port_str.parse().ok()?;
    if port == 0 {
        return None;
    }
    Some(format!("http://127.0.0.1:{port}"))
}

fn rewrite_root_attr(html: &str, attr_prefix: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(idx) = rest.find(attr_prefix) {
        let after_idx = idx + attr_prefix.len();
        out.push_str(&rest[..after_idx]);
        let tail = &rest[after_idx..];
        // Leave protocol-relative (`//...`) and already-prefixed (`/chat/...`) paths untouched.
        if !tail.starts_with('/')
            && !tail.starts_with("chat/")
            && !tail.starts_with("chat\"")
            && !tail.starts_with("chat'")
        {
            out.push_str("chat/");
        }
        rest = tail;
    }
    out.push_str(rest);
    out
}

fn rewrite_chat_index_html(html: &str) -> String {
    let mut out = rewrite_root_attr(html, "href=\"/");
    out = rewrite_root_attr(&out, "src=\"/");
    out = rewrite_root_attr(&out, "href='/");
    out = rewrite_root_attr(&out, "src='/");
    let base_tag = "<base href=\"/chat/\">";
    if !out.contains("<base ") {
        if let Some(idx) = out.to_ascii_lowercase().find("<head>") {
            let insert_at = idx + "<head>".len();
            out.insert_str(insert_at, base_tag);
        } else if let Some(idx) = out.to_ascii_lowercase().find("<head ")
            && let Some(end_rel) = out[idx..].find('>')
        {
            let insert_at = idx + end_rel + 1;
            out.insert_str(insert_at, base_tag);
        }
    }
    out
}

fn redact_json_value(val: &mut serde_json::Value, shared: &SharedServerState) {
    match val {
        serde_json::Value::String(s) => {
            *s = shared.sanitize_text(s);
        }
        serde_json::Value::Array(items) => {
            for item in items {
                redact_json_value(item, shared);
            }
        }
        serde_json::Value::Object(map) => {
            for v in map.values_mut() {
                redact_json_value(v, shared);
            }
        }
        _ => {}
    }
}

fn should_redact_json_subpath(subpath: &str, content_type: &str) -> bool {
    let ct_lower = content_type.to_ascii_lowercase();
    ct_lower.contains("application/json") || matches!(subpath, "/v1/models" | "/models" | "/props")
}

async fn read_bounded_chat_body(
    req: Request<Incoming>,
    body_timeout: Duration,
) -> Result<Bytes, Response<PanelBody>> {
    if let Some(cl_val) = req.headers().get(header::CONTENT_LENGTH) {
        let Ok(cl_str) = cl_val.to_str() else {
            return Err(json_error_response(
                StatusCode::BAD_REQUEST,
                "Invalid Content-Length header.",
            ));
        };
        let Ok(cl_num) = cl_str.trim().parse::<usize>() else {
            return Err(json_error_response(
                StatusCode::BAD_REQUEST,
                "Invalid Content-Length header.",
            ));
        };
        if cl_num > MAX_CHAT_PROXY_REQUEST_BYTES {
            return Err(json_error_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Chat request body exceeds 4 MiB limit.",
            ));
        }
    }

    let limited = Limited::new(req.into_body(), MAX_CHAT_PROXY_REQUEST_BYTES);
    match tokio::time::timeout(body_timeout, limited.collect()).await {
        Ok(Ok(collected)) => Ok(collected.to_bytes()),
        Ok(Err(err)) => {
            if err.is::<http_body_util::LengthLimitError>() {
                Err(json_error_response(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "Chat request body exceeds 4 MiB limit.",
                ))
            } else {
                Err(json_error_response(
                    StatusCode::BAD_REQUEST,
                    "Malformed request body.",
                ))
            }
        }
        Err(_) => Err(json_error_response(
            StatusCode::REQUEST_TIMEOUT,
            "Request body read timed out.",
        )),
    }
}

pub(super) struct ChatProxyStreamBody {
    rx: mpsc::Receiver<Bytes>,
    _guard: ProxyStreamGuard,
}

impl Body for ChatProxyStreamBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        match self.rx.poll_recv(cx) {
            Poll::Ready(Some(chunk)) => Poll::Ready(Some(Ok(Frame::data(chunk)))),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }
}

pub(super) async fn handle_chat_proxy(
    req: Request<Incoming>,
    raw_path: &str,
    raw_query: Option<&str>,
    shared: Arc<SharedServerState>,
    session: WebSession,
) -> Response<PanelBody> {
    let subpath = raw_path.strip_prefix("/chat").unwrap_or("/");
    if !is_safe_proxy_subpath(subpath) {
        return json_error_response(StatusCode::BAD_REQUEST, "Invalid chat proxy path.");
    }

    let method = req.method().clone();
    if !matches!(
        method,
        Method::GET | Method::HEAD | Method::POST | Method::PUT | Method::DELETE
    ) {
        return method_not_allowed("GET, HEAD, POST, PUT, DELETE");
    }

    let snap = shared.app_state.manager.snapshot();
    if snap.engine_kind != EngineKind::LlamaCpp {
        return json_error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "Chat proxy is only available when llama.cpp is running.",
        );
    }
    let EngineStatus::Running { endpoint, .. } = &snap.status else {
        return json_error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "llama-server is not currently running.",
        );
    };
    let Some(base_url) = strict_loopback_base_url(endpoint) else {
        return json_error_response(
            StatusCode::BAD_GATEWAY,
            "Refused non-loopback inference engine endpoint.",
        );
    };

    let Ok(proxy_permit) = Arc::clone(&shared.chat_proxy_gate).try_acquire_owned() else {
        return json_error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "Too many concurrent chat proxy requests.",
        );
    };

    let upstream_url = match raw_query {
        Some(q) if !q.is_empty() => format!("{base_url}{subpath}?{q}"),
        _ => format!("{base_url}{subpath}"),
    };

    let reqwest_method = match reqwest::Method::from_bytes(method.as_str().as_bytes()) {
        Ok(m) => m,
        Err(_) => return method_not_allowed("GET, HEAD, POST, PUT, DELETE"),
    };

    let content_type_hdr = req.headers().get(header::CONTENT_TYPE).cloned();
    let accept_hdr = req.headers().get(header::ACCEPT).cloned();

    let body_bytes = if matches!(method, Method::GET | Method::HEAD) {
        Bytes::new()
    } else {
        match read_bounded_chat_body(req, shared.body_read_timeout).await {
            Ok(b) => b,
            Err(resp) => return resp,
        }
    };

    let mut upstream_req = shared.proxy_client.request(reqwest_method, &upstream_url);
    if let Some(ct) = content_type_hdr.and_then(|v| v.to_str().ok().map(str::to_owned)) {
        upstream_req = upstream_req.header(reqwest::header::CONTENT_TYPE, ct);
    }
    if let Some(accept) = accept_hdr.and_then(|v| v.to_str().ok().map(str::to_owned)) {
        upstream_req = upstream_req.header(reqwest::header::ACCEPT, accept);
    }
    // Always request uncompressed payloads so HTML/JSON sanitization works cleanly.
    upstream_req = upstream_req.header(reqwest::header::ACCEPT_ENCODING, "identity");
    // SPD-01 / SPD-02: Inject the ephemeral Bearer key internally; never forward Cookie/Origin/Host.
    if let Some(api_key) = shared.app_state.manager.active_api_key() {
        upstream_req = upstream_req.bearer_auth(api_key);
    }
    if !body_bytes.is_empty() {
        upstream_req = upstream_req.body(body_bytes);
    }

    let mut upstream_resp = match upstream_req.send().await {
        Ok(resp) => resp,
        Err(err) => {
            tracing::warn!("Chat proxy upstream error: {err}");
            return json_error_response(
                StatusCode::BAD_GATEWAY,
                "Could not reach local llama-server.",
            );
        }
    };

    let status =
        StatusCode::from_u16(upstream_resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let resp_content_type = upstream_resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let is_sse = resp_content_type
        .to_ascii_lowercase()
        .contains("text/event-stream");
    let is_html = subpath == "/" && resp_content_type.to_ascii_lowercase().contains("text/html");
    let should_redact_json = !is_sse && should_redact_json_subpath(subpath, &resp_content_type);

    let mut builder = Response::builder().status(status);
    if !resp_content_type.is_empty()
        && let Ok(ct_val) = HeaderValue::from_str(&resp_content_type)
    {
        builder = builder.header(header::CONTENT_TYPE, ct_val);
    }
    if is_sse {
        builder = builder.header("x-accel-buffering", "no");
    }
    // Note: Intentionally strips ALL Access-Control-*, Set-Cookie, Server, and hop-by-hop headers.
    builder = apply_chat_proxy_security_headers(builder);

    if method == Method::HEAD {
        return builder
            .body(PanelBody::Full(Full::new(Bytes::new())))
            .unwrap_or_else(|_| empty_response(StatusCode::INTERNAL_SERVER_ERROR));
    }

    if is_html {
        let mut buf = Vec::new();
        while let Ok(Some(chunk)) = upstream_resp.chunk().await {
            if buf.len().saturating_add(chunk.len()) > MAX_CHAT_PROXY_HTML_BYTES {
                return json_error_response(
                    StatusCode::BAD_GATEWAY,
                    "Upstream chat HTML exceeded safety limit.",
                );
            }
            buf.extend_from_slice(&chunk);
        }
        let rewritten = rewrite_chat_index_html(&String::from_utf8_lossy(&buf));
        return builder
            .body(PanelBody::Full(Full::new(Bytes::from(rewritten))))
            .unwrap_or_else(|_| empty_response(StatusCode::INTERNAL_SERVER_ERROR));
    }

    if should_redact_json {
        let mut buf = Vec::new();
        let mut oversized = false;
        while let Ok(Some(chunk)) = upstream_resp.chunk().await {
            if buf.len().saturating_add(chunk.len()) > MAX_CHAT_PROXY_JSON_REDACT_BYTES {
                oversized = true;
                break;
            }
            buf.extend_from_slice(&chunk);
        }
        if !oversized {
            let sanitized_bytes = match serde_json::from_slice::<serde_json::Value>(&buf) {
                Ok(mut json_val) => {
                    redact_json_value(&mut json_val, &shared);
                    serde_json::to_vec(&json_val).unwrap_or_else(|_| {
                        shared
                            .sanitize_text(&String::from_utf8_lossy(&buf))
                            .into_bytes()
                    })
                }
                Err(_) => shared
                    .sanitize_text(&String::from_utf8_lossy(&buf))
                    .into_bytes(),
            };
            return builder
                .body(PanelBody::Full(Full::new(Bytes::from(sanitized_bytes))))
                .unwrap_or_else(|_| empty_response(StatusCode::INTERNAL_SERVER_ERROR));
        }
        let (tx, rx) = mpsc::channel::<Bytes>(16);
        let mut gen_rx = shared.generation_tx.subscribe();
        let mut revoked_rx = session.revoked_tx.subscribe();
        let expiry_sleep =
            tokio::time::sleep_until(tokio::time::Instant::from_std(session.expires_at));
        tokio::spawn(async move {
            tokio::pin!(expiry_sleep);
            if !buf.is_empty() && tx.send(Bytes::from(buf)).await.is_err() {
                return;
            }
            loop {
                tokio::select! {
                    biased;
                    _ = tx.closed() => break,
                    _ = gen_rx.changed() => break,
                    _ = revoked_rx.changed() => {
                        if *revoked_rx.borrow() { break; }
                    }
                    _ = &mut expiry_sleep => break,
                    chunk_res = upstream_resp.chunk() => {
                        match chunk_res {
                            Ok(Some(chunk)) => {
                                if tx.send(chunk).await.is_err() { break; }
                            }
                            _ => break,
                        }
                    }
                }
            }
        });
        return builder
            .body(PanelBody::ProxyStream(ChatProxyStreamBody {
                rx,
                _guard: ProxyStreamGuard {
                    _permit: proxy_permit,
                },
            }))
            .unwrap_or_else(|_| empty_response(StatusCode::INTERNAL_SERVER_ERROR));
    }

    let (tx, rx) = mpsc::channel::<Bytes>(16);
    let mut gen_rx = shared.generation_tx.subscribe();
    let mut revoked_rx = session.revoked_tx.subscribe();
    let expiry_sleep = tokio::time::sleep_until(tokio::time::Instant::from_std(session.expires_at));
    tokio::spawn(async move {
        tokio::pin!(expiry_sleep);
        loop {
            tokio::select! {
                biased;
                _ = tx.closed() => break,
                _ = gen_rx.changed() => break,
                _ = revoked_rx.changed() => {
                    if *revoked_rx.borrow() { break; }
                }
                _ = &mut expiry_sleep => break,
                chunk_res = upstream_resp.chunk() => {
                    match chunk_res {
                        Ok(Some(chunk)) => {
                            if tx.send(chunk).await.is_err() { break; }
                        }
                        _ => break,
                    }
                }
            }
        }
    });
    builder
        .body(PanelBody::ProxyStream(ChatProxyStreamBody {
            rx,
            _guard: ProxyStreamGuard {
                _permit: proxy_permit,
            },
        }))
        .unwrap_or_else(|_| empty_response(StatusCode::INTERNAL_SERVER_ERROR))
}
