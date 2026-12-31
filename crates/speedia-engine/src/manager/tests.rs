use std::time::{Duration, Instant};

use super::health::{
    MAX_HEALTH_BODY_BYTES, MAX_SLOTS_BODY_BYTES, SlotsPollResult, is_poll_due, poll_llama_slots,
};
use super::*;

#[test]
fn poll_due_handles_none_immediately_without_instant_underflow() {
    assert!(is_poll_due(None, Duration::from_secs(3600)));
    assert!(!is_poll_due(Some(Instant::now()), Duration::from_secs(60)));
    assert!(is_poll_due(Some(Instant::now()), Duration::ZERO));
}

#[test]
fn loopback_health_and_slots_refuse_redirects_and_bound_response_bodies() {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn spawn_one_shot(response_head: String, body: Vec<u8>) -> u16 {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback");
        let port = listener.local_addr().expect("local addr").port();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0_u8; 1024];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(response_head.as_bytes());
                let _ = stream.write_all(&body);
                let _ = stream.flush();
            }
        });
        port
    }

    // Redirect must NOT be followed (treated as Unhealthy / non-2xx).
    let target_listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind target");
    let target_port = target_listener.local_addr().expect("target addr").port();
    let redirect_port = spawn_one_shot(
        format!(
            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{target_port}/ok\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ),
        Vec::new(),
    );
    let res = check_llama_health("127.0.0.1", redirect_port, Duration::from_secs(2));
    assert!(matches!(
        res,
        HealthCheckResult::Unhealthy { ref reason } if reason.contains("302")
    ));

    // Oversized 503 health body must fall back cleanly without buffering unbounded memory.
    let huge_health_body = vec![b'x'; MAX_HEALTH_BODY_BYTES + 128];
    let health_port = spawn_one_shot(
        format!(
            "HTTP/1.1 503 Service Unavailable\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            huge_health_body.len()
        ),
        huge_health_body,
    );
    let res_503 = check_llama_health("127.0.0.1", health_port, Duration::from_secs(2));
    assert!(matches!(
        res_503,
        HealthCheckResult::Loading { ref message } if message == "model is loading"
    ));

    // Oversized /slots body must be rejected as TransientError.
    let huge_slots_body = vec![b' '; MAX_SLOTS_BODY_BYTES + 128];
    let slots_port = spawn_one_shot(
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            huge_slots_body.len()
        ),
        huge_slots_body,
    );
    assert_eq!(
        poll_llama_slots("127.0.0.1", slots_port),
        SlotsPollResult::TransientError
    );
}
