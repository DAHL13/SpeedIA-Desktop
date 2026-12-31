use std::time::{Duration, Instant};

use reqwest::blocking::Client;

use super::process::format_endpoint;
use super::types::HealthCheckResult;

pub(super) const MAX_HEALTH_BODY_BYTES: usize = 64 * 1024;
pub(super) const MAX_SLOTS_BODY_BYTES: usize = 512 * 1024;

/// Polls `llama-server`'s `/health` endpoint on loopback.
pub fn check_llama_health(host: &str, port: u16, timeout: Duration) -> HealthCheckResult {
    let Ok(client) = crate::loopback_http::build_loopback_http_client(Some(timeout)) else {
        return HealthCheckResult::Unhealthy {
            reason: "failed to build loopback HTTP client".to_owned(),
        };
    };
    check_llama_health_with_client(&client, host, port, timeout, None)
}

pub(super) fn check_llama_health_with_client(
    client: &Client,
    host: &str,
    port: u16,
    timeout: Duration,
    api_key: Option<&str>,
) -> HealthCheckResult {
    let url = format!("{}/health", format_endpoint(host, port));
    let mut req = client.get(&url).timeout(timeout);
    if let Some(key) = api_key {
        req = req.bearer_auth(key);
    }
    match req.send() {
        Ok(resp) => {
            let code = resp.status();
            if code.is_success() {
                HealthCheckResult::Ready
            } else if code.as_u16() == 503 {
                let body =
                    crate::loopback_http::read_bounded_http_body(resp, MAX_HEALTH_BODY_BYTES)
                        .unwrap_or_default();
                let msg =
                    parse_health_message(&body).unwrap_or_else(|| "model is loading".to_owned());
                HealthCheckResult::Loading { message: msg }
            } else {
                HealthCheckResult::Unhealthy {
                    reason: format!("health endpoint returned HTTP {code}"),
                }
            }
        }
        Err(err) => HealthCheckResult::Unhealthy {
            reason: format!("health check failed: {err}"),
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SlotsPollResult {
    Busy,
    Idle,
    Unavailable(u16),
    TransientError,
}

pub(super) fn poll_llama_slots(host: &str, port: u16) -> SlotsPollResult {
    let Ok(client) =
        crate::loopback_http::build_loopback_http_client(Some(Duration::from_millis(300)))
    else {
        return SlotsPollResult::TransientError;
    };
    poll_llama_slots_with_client(&client, host, port, None)
}

pub(super) fn poll_llama_slots_with_client(
    client: &Client,
    host: &str,
    port: u16,
    api_key: Option<&str>,
) -> SlotsPollResult {
    let url = format!("{}/slots", format_endpoint(host, port));
    let mut req = client.get(&url).timeout(Duration::from_millis(300));
    if let Some(key) = api_key {
        req = req.bearer_auth(key);
    }
    let Ok(resp) = req.send() else {
        return SlotsPollResult::TransientError;
    };
    let status = resp.status();
    if matches!(status.as_u16(), 401 | 404 | 501) {
        return SlotsPollResult::Unavailable(status.as_u16());
    }
    if !status.is_success() {
        return SlotsPollResult::TransientError;
    }
    let Ok(body) = crate::loopback_http::read_bounded_http_body(resp, MAX_SLOTS_BODY_BYTES) else {
        return SlotsPollResult::TransientError;
    };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&body) else {
        return SlotsPollResult::TransientError;
    };
    let Some(slots) = json.as_array() else {
        return SlotsPollResult::TransientError;
    };
    let busy = slots.iter().any(|slot| {
        slot.get("is_processing")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    });
    if busy {
        SlotsPollResult::Busy
    } else {
        SlotsPollResult::Idle
    }
}

/// Best-effort query to `llama-server`'s `/slots` endpoint to detect active generation.
pub fn check_llama_slots_busy(host: &str, port: u16) -> Option<bool> {
    match poll_llama_slots(host, port) {
        SlotsPollResult::Busy => Some(true),
        SlotsPollResult::Idle => Some(false),
        SlotsPollResult::Unavailable(_) | SlotsPollResult::TransientError => None,
    }
}

pub(super) fn is_poll_due(last: Option<Instant>, interval: Duration) -> bool {
    last.is_none_or(|t| t.elapsed() >= interval)
}

pub(super) fn parse_health_message(body: &str) -> Option<String> {
    let val: serde_json::Value = serde_json::from_str(body).ok()?;
    val.get("error")
        .and_then(|e| e.get("message"))
        .and_then(serde_json::Value::as_str)
        .or_else(|| val.get("status").and_then(serde_json::Value::as_str))
        .map(str::to_owned)
}
