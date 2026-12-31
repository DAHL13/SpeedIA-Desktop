use std::convert::Infallible;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http::{HeaderValue, Request, Response, StatusCode, header};
use http_body::{Body, Frame};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::Sleep;

use crate::web_panel::dto::WebErrorBody;
use crate::web_panel::security::{MAX_BODY_BYTES, WEB_PANEL_CSP, apply_security_headers};

use super::chat_proxy::ChatProxyStreamBody;
use super::state::SharedServerState;

/// RAII guard decrementing active SSE count and returning [`TelemetrySampler`] to idle zero-polling.
pub(super) struct SseClientGuard {
    pub(super) shared: Arc<SharedServerState>,
}

impl Drop for SseClientGuard {
    fn drop(&mut self) {
        self.shared.sse_clients.fetch_sub(1, Ordering::SeqCst);
        self.shared.app_state.telemetry.remove_web_client();
    }
}

/// Streaming HTTP response body backed by a bounded `mpsc` channel for SSE events.
pub(super) struct SseStreamBody {
    pub(super) rx: mpsc::Receiver<Bytes>,
    pub(super) _guard: SseClientGuard,
}

impl Body for SseStreamBody {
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

/// Unified response body supporting buffered payloads and streaming SSE responses.
pub(super) enum PanelBody {
    Full(Full<Bytes>),
    Stream(SseStreamBody),
    ProxyStream(ChatProxyStreamBody),
}

impl Body for PanelBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        match self.get_mut() {
            PanelBody::Full(inner) => Pin::new(inner).poll_frame(cx),
            PanelBody::Stream(inner) => Pin::new(inner).poll_frame(cx),
            PanelBody::ProxyStream(inner) => Pin::new(inner).poll_frame(cx),
        }
    }

    fn is_end_stream(&self) -> bool {
        match self {
            PanelBody::Full(inner) => inner.is_end_stream(),
            PanelBody::Stream(_) | PanelBody::ProxyStream(_) => false,
        }
    }

    fn size_hint(&self) -> http_body::SizeHint {
        match self {
            PanelBody::Full(inner) => inner.size_hint(),
            PanelBody::Stream(inner) => inner.size_hint(),
            PanelBody::ProxyStream(inner) => inner.size_hint(),
        }
    }
}

/// `TcpStream` wrapper enforcing a bounded per-write timeout so stalled clients cannot hold slots forever.
pub(super) struct TimedTcpStream {
    inner: TcpStream,
    write_timeout: Duration,
    write_sleep: Option<Pin<Box<Sleep>>>,
}

impl TimedTcpStream {
    pub(super) fn new(inner: TcpStream, write_timeout: Duration) -> Self {
        Self {
            inner,
            write_timeout,
            write_sleep: None,
        }
    }
}

impl AsyncRead for TimedTcpStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for TimedTcpStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match Pin::new(&mut self.inner).poll_write(cx, buf) {
            Poll::Ready(res) => {
                self.write_sleep = None;
                Poll::Ready(res)
            }
            Poll::Pending => {
                let timeout = self.write_timeout;
                let sleep = self
                    .write_sleep
                    .get_or_insert_with(|| Box::pin(tokio::time::sleep(timeout)));
                if sleep.as_mut().poll(cx).is_ready() {
                    self.write_sleep = None;
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "web panel write timeout",
                    )));
                }
                Poll::Pending
            }
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

pub(super) fn empty_response(status: StatusCode) -> Response<PanelBody> {
    apply_security_headers(Response::builder().status(status))
        .body(PanelBody::Full(Full::new(Bytes::new())))
        .unwrap_or_else(|_| Response::new(PanelBody::Full(Full::new(Bytes::new()))))
}

pub(super) fn json_error_response(status: StatusCode, message: &str) -> Response<PanelBody> {
    let payload = serde_json::to_vec(&WebErrorBody {
        error: message.to_owned(),
    })
    .unwrap_or_else(|_| b"{\"error\":\"internal error\"}".to_vec());
    apply_security_headers(
        Response::builder()
            .status(status)
            .header(header::CONTENT_TYPE, "application/json; charset=utf-8"),
    )
    .body(PanelBody::Full(Full::new(Bytes::from(payload))))
    .unwrap_or_else(|_| empty_response(status))
}

pub(super) fn json_ok_response<T: serde::Serialize>(value: &T) -> Response<PanelBody> {
    match serde_json::to_vec(value) {
        Ok(bytes) => apply_security_headers(
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "application/json; charset=utf-8"),
        )
        .body(PanelBody::Full(Full::new(Bytes::from(bytes))))
        .unwrap_or_else(|_| empty_response(StatusCode::INTERNAL_SERVER_ERROR)),
        Err(_) => json_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to serialize response.",
        ),
    }
}

pub(super) fn raw_service_unavailable_response() -> Vec<u8> {
    const BODY: &str = r#"{"error":"Service unavailable"}"#;
    format!(
        "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json; charset=utf-8\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: {WEB_PANEL_CSP}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{BODY}",
        BODY.len()
    )
    .into_bytes()
}

pub(super) fn method_not_allowed(allow: &'static str) -> Response<PanelBody> {
    apply_security_headers(
        Response::builder()
            .status(StatusCode::METHOD_NOT_ALLOWED)
            .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
            .header(header::ALLOW, allow),
    )
    .body(PanelBody::Full(Full::new(Bytes::from_static(
        b"{\"error\":\"Method not allowed\"}",
    ))))
    .unwrap_or_else(|_| empty_response(StatusCode::METHOD_NOT_ALLOWED))
}

pub(super) fn too_many_requests(retry_after_secs: u64) -> Response<PanelBody> {
    let mut builder = apply_security_headers(
        Response::builder()
            .status(StatusCode::TOO_MANY_REQUESTS)
            .header(header::CONTENT_TYPE, "application/json; charset=utf-8"),
    );
    if let Ok(val) = HeaderValue::from_str(&retry_after_secs.to_string()) {
        builder = builder.header(header::RETRY_AFTER, val);
    }
    builder
        .body(PanelBody::Full(Full::new(Bytes::from_static(
            b"{\"error\":\"Too many failed authentication attempts. Please wait and try again.\"}",
        ))))
        .unwrap_or_else(|_| empty_response(StatusCode::TOO_MANY_REQUESTS))
}

pub(super) async fn read_bounded_body(
    req: Request<Incoming>,
    body_timeout: Duration,
) -> Result<Bytes, Response<PanelBody>> {
    // Reject declared Content-Length > MAX_BODY_BYTES before reading a single byte.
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
        if cl_num > MAX_BODY_BYTES {
            return Err(json_error_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Request body exceeds 16 KiB limit.",
            ));
        }
    }

    let limited = Limited::new(req.into_body(), MAX_BODY_BYTES);
    match tokio::time::timeout(body_timeout, limited.collect()).await {
        Ok(Ok(collected)) => Ok(collected.to_bytes()),
        Ok(Err(err)) => {
            if err.is::<http_body_util::LengthLimitError>() {
                Err(json_error_response(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "Request body exceeds 16 KiB limit.",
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
