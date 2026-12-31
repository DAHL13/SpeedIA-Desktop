//! Optional loopback-only local web panel module (Stage 7, Decisions D21–D30).
//!
//! Disabled by default, bound strictly to `127.0.0.1`, authenticated via a per-activation
//! 32-byte CSPRNG token exchanged for an `HttpOnly; SameSite=Strict` cookie, protected
//! against DNS rebinding and CSRF (`Host`, `Origin`, `X-SpeedIA-CSRF`, `Sec-Fetch-Site`),
//! serving only compile-time embedded UI assets and a closed list of read + start/stop APIs.

pub mod assets;
pub mod dto;
pub mod security;
pub mod server;

use std::sync::Mutex;

use speedia_engine::{EngineRuntimeSnapshot, LogEntry, TelemetrySample};

use crate::AppEngineState;
use crate::web_panel::dto::WebPanelStatusSnapshot;
use crate::web_panel::security::WEB_PANEL_BIND_HOST;
use crate::web_panel::server::{RunningWebPanel, WebPanelConfig};

struct ControllerInner {
    enabled: bool,
    configured_port: Option<u16>,
    running: Option<RunningWebPanel>,
    last_error: Option<String>,
}

/// Thread-safe lifecycle controller for the optional local web panel.
pub struct WebPanelController {
    lifecycle_lock: Mutex<()>,
    inner: Mutex<ControllerInner>,
}

impl Default for WebPanelController {
    fn default() -> Self {
        Self::new()
    }
}

impl WebPanelController {
    /// Creates a new stopped controller (disabled by default per Decision D29).
    pub fn new() -> Self {
        Self {
            lifecycle_lock: Mutex::new(()),
            inner: Mutex::new(ControllerInner {
                enabled: false,
                configured_port: None,
                running: None,
                last_error: None,
            }),
        }
    }

    /// Initializes persisted preferences (`enabled` and optional fixed `port`) without starting yet.
    pub fn set_initial_preferences(&self, enabled: bool, configured_port: Option<u16>) {
        let mut guard = self.lock_inner();
        guard.enabled = enabled;
        guard.configured_port = configured_port;
    }

    fn lock_inner(&self) -> std::sync::MutexGuard<'_, ControllerInner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock_lifecycle(&self) -> std::sync::MutexGuard<'_, ()> {
        self.lifecycle_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Starts (or restarts) the local web panel server with the supplied configuration.
    pub fn start_with_config(
        &self,
        app_state: AppEngineState,
        config: WebPanelConfig,
    ) -> Result<WebPanelStatusSnapshot, String> {
        let _lifecycle = self.lock_lifecycle();
        let configured_port = config.port;
        // Stop any existing server outside of creating a new one so fixed ports are freed first.
        let prev = {
            let mut guard = self.lock_inner();
            guard.running.take()
        };
        if let Some(old) = prev {
            old.stop();
        }

        match RunningWebPanel::start(app_state, config) {
            Ok(server) => {
                let (replaced, snapshot) = {
                    let mut guard = self.lock_inner();
                    guard.enabled = true;
                    guard.configured_port = configured_port;
                    guard.last_error = None;
                    let replaced = guard.running.replace(server);
                    let snap = build_snapshot(&guard);
                    (replaced, snap)
                };
                // Never drop/join a RunningWebPanel while holding `self.inner` (H4-07).
                drop(replaced);
                Ok(snapshot)
            }
            Err(err) => {
                let mut guard = self.lock_inner();
                guard.enabled = false;
                guard.configured_port = configured_port;
                guard.last_error = Some(err.clone());
                Err(err)
            }
        }
    }

    /// Starts the local web panel on `127.0.0.1` using an optional fixed port (`None` = OS random port).
    pub fn start(
        &self,
        app_state: AppEngineState,
        port: Option<u16>,
    ) -> Result<WebPanelStatusSnapshot, String> {
        let config = WebPanelConfig {
            port,
            ..WebPanelConfig::default()
        };
        self.start_with_config(app_state, config)
    }

    /// Stops the local web panel server cleanly, closing all active sessions and SSE clients.
    pub fn stop(&self) -> WebPanelStatusSnapshot {
        let _lifecycle = self.lock_lifecycle();
        let prev = {
            let mut guard = self.lock_inner();
            guard.enabled = false;
            guard.last_error = None;
            guard.running.take()
        };
        if let Some(old) = prev {
            old.stop();
        }
        let guard = self.lock_inner();
        build_snapshot(&guard)
    }

    /// Stops the server during application exit without clearing persisted preference flags.
    pub fn shutdown(&self) {
        let _lifecycle = self.lock_lifecycle();
        let prev = {
            let mut guard = self.lock_inner();
            guard.running.take()
        };
        if let Some(old) = prev {
            old.stop();
        }
    }

    /// Generates a fresh one-time access link without invalidating existing sessions (Decision D38).
    pub fn generate_access_link(&self) -> Result<WebPanelStatusSnapshot, String> {
        let guard = self.lock_inner();
        let Some(running) = guard.running.as_ref() else {
            return Err("Local web panel is not running.".to_owned());
        };
        let _ = running.shared.generate_access_link()?;
        Ok(build_snapshot(&guard))
    }

    /// Generates a fresh one-time access link redirecting straight to `/chat/` (SPD-02).
    pub fn generate_chat_link(&self) -> Result<String, String> {
        let guard = self.lock_inner();
        let Some(running) = guard.running.as_ref() else {
            return Err("Local web panel is not running.".to_owned());
        };
        running.shared.generate_chat_link()
    }

    /// Rotates the 32-byte access token, invalidating all active cookies and closing all SSE streams (Decision D29).
    pub fn rotate_token(&self) -> Result<WebPanelStatusSnapshot, String> {
        let guard = self.lock_inner();
        let Some(running) = guard.running.as_ref() else {
            return Err("Local web panel is not running.".to_owned());
        };
        let _ = running.shared.rotate_token()?;
        Ok(build_snapshot(&guard))
    }

    /// Returns a snapshot suitable for the desktop Settings UI (never exposed over HTTP).
    pub fn snapshot(&self) -> WebPanelStatusSnapshot {
        let guard = self.lock_inner();
        build_snapshot(&guard)
    }

    /// Broadcasts a sanitized engine runtime snapshot to active authenticated SSE clients.
    pub fn broadcast_engine_status(&self, snap: &EngineRuntimeSnapshot) {
        let shared = {
            let guard = self.lock_inner();
            guard
                .running
                .as_ref()
                .map(|r| std::sync::Arc::clone(&r.shared))
        };
        if let Some(shared) = shared {
            shared.broadcast_engine_status(snap);
        }
    }

    /// Broadcasts a telemetry sample to active authenticated SSE clients.
    pub fn broadcast_telemetry(&self, sample: &TelemetrySample) {
        let shared = {
            let guard = self.lock_inner();
            guard
                .running
                .as_ref()
                .map(|r| std::sync::Arc::clone(&r.shared))
        };
        if let Some(shared) = shared {
            shared.broadcast_telemetry(sample);
        }
    }

    /// Broadcasts a log entry to active authenticated SSE clients.
    pub fn broadcast_log(&self, entry: &LogEntry) {
        let shared = {
            let guard = self.lock_inner();
            guard
                .running
                .as_ref()
                .map(|r| std::sync::Arc::clone(&r.shared))
        };
        if let Some(shared) = shared {
            shared.broadcast_log(entry);
        }
    }

    /// Refreshes the redaction roots used by live SSE broadcasts when settings change.
    pub fn refresh_redaction_roots(&self, settings: &speedia_engine::EngineSettings) {
        let shared = {
            let guard = self.lock_inner();
            guard
                .running
                .as_ref()
                .map(|r| std::sync::Arc::clone(&r.shared))
        };
        if let Some(shared) = shared {
            shared.refresh_redaction_roots(settings);
        }
    }

    /// Broadcasts an active-profile change to active authenticated SSE clients (using opaque profile ID).
    pub fn broadcast_profile_changed(&self, real_profile_id: &str, restarted: bool) {
        let shared = {
            let guard = self.lock_inner();
            guard
                .running
                .as_ref()
                .map(|r| std::sync::Arc::clone(&r.shared))
        };
        if let Some(shared) = shared {
            shared.broadcast_profile_changed(real_profile_id, restarted);
        }
    }
}

fn build_snapshot(inner: &ControllerInner) -> WebPanelStatusSnapshot {
    if let Some(running) = inner.running.as_ref() {
        WebPanelStatusSnapshot {
            enabled: true,
            running: true,
            bind_host: WEB_PANEL_BIND_HOST.to_owned(),
            configured_port: inner.configured_port,
            active_port: Some(running.shared.port),
            url_with_token: running.shared.access_token_url(),
            active_sessions: running.shared.active_session_count(),
            sse_clients: running.shared.sse_client_count(),
            last_error: inner.last_error.clone(),
        }
    } else {
        WebPanelStatusSnapshot {
            enabled: inner.enabled,
            running: false,
            bind_host: WEB_PANEL_BIND_HOST.to_owned(),
            configured_port: inner.configured_port,
            active_port: None,
            url_with_token: None,
            active_sessions: 0,
            sse_clients: 0,
            last_error: inner.last_error.clone(),
        }
    }
}
