//! Shared hardened loopback HTTP client and bounded response body reader.

use std::fmt;
use std::io::Read;
use std::time::Duration;

use reqwest::blocking::{Client, Response};
use reqwest::redirect::Policy;

/// Error returned when reading a bounded loopback HTTP response body.
#[derive(Debug)]
pub(crate) enum LoopbackBodyReadError {
    Io(std::io::Error),
    TooLarge { max_bytes: usize },
}

impl fmt::Display for LoopbackBodyReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "{err}"),
            Self::TooLarge { max_bytes } => {
                write!(f, "loopback HTTP response exceeded {max_bytes} byte limit")
            }
        }
    }
}

/// Builds a blocking HTTP client for local loopback endpoints with proxy bypass and redirects
/// disabled (`Policy::none()`).
pub(crate) fn build_loopback_http_client(
    timeout: Option<Duration>,
) -> Result<Client, reqwest::Error> {
    crate::download::ensure_rustls_provider();
    let mut builder = Client::builder().no_proxy().redirect(Policy::none());
    if let Some(t) = timeout {
        builder = builder.timeout(t);
    }
    builder.build()
}

/// Reads an HTTP response body into a lossy UTF-8 `String`, rejecting payloads larger than
/// `max_bytes`.
pub(crate) fn read_bounded_http_body(
    resp: Response,
    max_bytes: usize,
) -> Result<String, LoopbackBodyReadError> {
    let mut buf = Vec::new();
    resp.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(LoopbackBodyReadError::Io)?;
    if buf.len() > max_bytes {
        return Err(LoopbackBodyReadError::TooLarge { max_bytes });
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn loopback_http_client_refuses_redirects() {
        let target = TcpListener::bind("127.0.0.1:0").expect("bind target");
        let target_addr = target.local_addr().expect("target addr");
        let hit_target = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let hit_target_clone = std::sync::Arc::clone(&hit_target);
        target.set_nonblocking(true).expect("nonblocking");
        let stop_target = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_target_clone = std::sync::Arc::clone(&stop_target);
        let target_handle = std::thread::spawn(move || {
            while !stop_target_clone.load(std::sync::atomic::Ordering::SeqCst) {
                match target.accept() {
                    Ok((mut stream, _)) => {
                        hit_target_clone.store(true, std::sync::atomic::Ordering::SeqCst);
                        let mut buf = [0_u8; 512];
                        let _ = stream.read(&mut buf);
                        let _ = stream.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\nConnection: close\r\n\r\nshould-no",
                        );
                        break;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        let redirector = TcpListener::bind("127.0.0.1:0").expect("bind redirector");
        let redir_addr = redirector.local_addr().expect("redir addr");
        let redir_handle = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = redirector.accept() {
                let mut buf = [0_u8; 512];
                let _ = stream.read(&mut buf);
                let resp = format!(
                    "HTTP/1.1 302 Found\r\nLocation: http://{target_addr}/secret\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let client = build_loopback_http_client(Some(Duration::from_secs(2))).expect("client");
        let resp = client
            .get(format!("http://{redir_addr}/start"))
            .send()
            .expect("send");
        assert_eq!(resp.status().as_u16(), 302);
        assert!(
            !hit_target.load(std::sync::atomic::Ordering::SeqCst),
            "redirect target must never be requested"
        );

        stop_target.store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = redir_handle.join();
        let _ = target_handle.join();
    }

    #[test]
    fn read_bounded_http_body_enforces_byte_limit() {
        let server = TcpListener::bind("127.0.0.1:0").expect("bind server");
        let addr = server.local_addr().expect("addr");
        let handle = std::thread::spawn(move || {
            for body in ["ok-12", "too-long-payload"] {
                if let Ok((mut stream, _)) = server.accept() {
                    let mut buf = [0_u8; 512];
                    let _ = stream.read(&mut buf);
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                }
            }
        });

        let client = build_loopback_http_client(Some(Duration::from_secs(2))).expect("client");
        let ok_resp = client
            .get(format!("http://{addr}/1"))
            .send()
            .expect("ok resp");
        let ok_body = read_bounded_http_body(ok_resp, 5).expect("within limit");
        assert_eq!(ok_body, "ok-12");

        let big_resp = client
            .get(format!("http://{addr}/2"))
            .send()
            .expect("big resp");
        let err = read_bounded_http_body(big_resp, 5).expect_err("must reject oversized body");
        assert!(matches!(
            err,
            LoopbackBodyReadError::TooLarge { max_bytes: 5 }
        ));

        let _ = handle.join();
    }
}
