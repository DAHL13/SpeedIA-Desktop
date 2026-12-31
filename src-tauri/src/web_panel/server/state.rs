use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use speedia_engine::{EngineRuntimeSnapshot, EngineSettings, LogEntry, TelemetrySample};
use tokio::sync::{Semaphore, broadcast, watch};

use crate::AppEngineState;
use crate::web_panel::security::{
    MAX_SSE_EVENT_BYTES, WEB_PANEL_BIND_HOST, collect_redaction_roots_with_settings,
};

use super::opaque_ids::OpaqueIdRegistry;
use super::sessions::SessionStore;

/// Sanitized SSE event broadcast to active authenticated clients.
#[derive(Debug, Clone)]
pub(crate) struct SseBroadcastEvent {
    pub event_name: &'static str,
    pub json_data: String,
}

/// Shared runtime state held by the running HTTP server.
pub(crate) struct SharedServerState {
    pub app_state: AppEngineState,
    pub port: u16,
    pub body_read_timeout: Duration,
    pub(super) redaction_roots: Mutex<Vec<PathBuf>>,
    pub(super) sessions: Mutex<SessionStore>,
    pub(super) opaque_ids: Mutex<OpaqueIdRegistry>,
    pub(super) blocking_cancel: Arc<AtomicBool>,
    pub(super) model_scan_gate: Arc<Semaphore>,
    pub(super) chat_proxy_gate: Arc<Semaphore>,
    pub(super) proxy_client: reqwest::Client,
    pub(super) sse_clients: AtomicUsize,
    pub(super) sse_tx: broadcast::Sender<SseBroadcastEvent>,
    pub(super) generation_tx: watch::Sender<u64>,
}

impl SharedServerState {
    pub fn access_token_url(&self) -> Option<String> {
        let guard = lock_unpoisoned(&self.sessions);
        guard.access_token.as_ref().map(|token| {
            format!(
                "http://{}:{}/?t={}",
                WEB_PANEL_BIND_HOST,
                self.port,
                token.expose_secret()
            )
        })
    }

    pub fn generate_access_link(&self) -> Result<String, String> {
        let mut guard = lock_unpoisoned(&self.sessions);
        let token = guard.generate_access_token()?;
        Ok(format!(
            "http://{}:{}/?t={}",
            WEB_PANEL_BIND_HOST,
            self.port,
            token.expose_secret()
        ))
    }

    pub fn generate_chat_link(&self) -> Result<String, String> {
        let mut guard = lock_unpoisoned(&self.sessions);
        let token = guard.generate_access_token()?;
        Ok(format!(
            "http://{}:{}/?t={}&next=chat",
            WEB_PANEL_BIND_HOST,
            self.port,
            token.expose_secret()
        ))
    }

    pub fn active_session_count(&self) -> usize {
        let mut guard = lock_unpoisoned(&self.sessions);
        guard.purge_expired(Instant::now());
        guard.sessions.len()
    }

    pub fn sse_client_count(&self) -> usize {
        self.sse_clients.load(Ordering::SeqCst)
    }

    pub fn rotate_token(&self) -> Result<String, String> {
        let next_url = {
            let mut guard = lock_unpoisoned(&self.sessions);
            let next_token = guard.rotate()?;
            format!(
                "http://{}:{}/?t={}",
                WEB_PANEL_BIND_HOST,
                self.port,
                next_token.expose_secret()
            )
        };
        // Rotate opaque ID secret and purge prior ID mappings alongside session rotation (H4-08).
        lock_unpoisoned(&self.opaque_ids).reset()?;
        // Disconnect all live SSE streams immediately when rotating the token (Decision D29).
        let next_gen = self.generation_tx.borrow().wrapping_add(1);
        let _ = self.generation_tx.send(next_gen);
        Ok(next_url)
    }

    pub fn broadcast_event(&self, event_name: &'static str, json_data: String) {
        if self.sse_clients.load(Ordering::SeqCst) == 0 {
            return;
        }
        if json_data.len() > MAX_SSE_EVENT_BYTES {
            return;
        }
        let _ = self.sse_tx.send(SseBroadcastEvent {
            event_name,
            json_data,
        });
    }

    pub fn refresh_redaction_roots(&self, settings: &EngineSettings) {
        let roots = collect_redaction_roots_with_settings(&self.app_state.paths, settings);
        *lock_unpoisoned(&self.redaction_roots) = roots;
    }

    pub fn broadcast_engine_status(&self, snap: &EngineRuntimeSnapshot) {
        if self.sse_clients.load(Ordering::SeqCst) == 0 {
            return;
        }
        let dto = self.sanitize_status(snap);
        if let Ok(json) = serde_json::to_string(&dto) {
            self.broadcast_event("engine_status", json);
        }
    }

    pub fn broadcast_telemetry(&self, sample: &TelemetrySample) {
        if self.sse_clients.load(Ordering::SeqCst) == 0 {
            return;
        }
        let sanitized = self.sanitize_telemetry_sample(sample);
        if let Ok(json) = serde_json::to_string(&sanitized) {
            self.broadcast_event("telemetry_sample", json);
        }
    }

    pub fn broadcast_log(&self, entry: &LogEntry) {
        if self.sse_clients.load(Ordering::SeqCst) == 0 {
            return;
        }
        let sanitized = self.sanitize_log_entry(entry);
        if let Ok(json) = serde_json::to_string(&sanitized) {
            self.broadcast_event("engine_log", json);
        }
    }

    pub fn broadcast_profile_changed(&self, real_profile_id: &str, restarted: bool) {
        if self.sse_clients.load(Ordering::SeqCst) == 0 {
            return;
        }
        let opaque_id = {
            let mut reg = lock_unpoisoned(&self.opaque_ids);
            reg.register_profile(real_profile_id)
        };
        let payload = serde_json::json!({
            "active_profile_id": opaque_id,
            "restarted": restarted,
        });
        if let Ok(json) = serde_json::to_string(&payload) {
            self.broadcast_event("profile_changed", json);
        }
    }
}

pub(super) fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
