use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use http::{HeaderValue, Response, StatusCode, header};
use http_body_util::Full;
use tokio::sync::watch;

use crate::web_panel::security::{
    AuthRateLimiter, MAX_ACTIVE_SESSIONS, MAX_COOKIE_FAILURES_PER_MINUTE, SESSION_ABSOLUTE_TTL,
    SecretToken, SessionCookiePresence, apply_security_headers, extract_query_token,
    extract_safe_next_redirect, format_clear_session_set_cookie, format_session_set_cookie,
    inspect_session_cookie,
};

use super::http_io::{PanelBody, empty_response, json_error_response, too_many_requests};
use super::state::{SharedServerState, lock_unpoisoned};

/// Authenticated browser session stored purely in memory (never persisted to disk).
#[derive(Clone)]
pub(super) struct WebSession {
    pub(super) id: SecretToken,
    pub(super) csrf_token: SecretToken,
    pub(super) expires_at: Instant,
    pub(super) revoked_tx: Arc<watch::Sender<bool>>,
}

pub(super) struct SessionStore {
    pub(super) access_token: Option<SecretToken>,
    pub(super) sessions: VecDeque<WebSession>,
    pub(super) handshake_rate_limiter: AuthRateLimiter,
    pub(super) cookie_rate_limiter: AuthRateLimiter,
    pub(super) session_ttl: Duration,
}

impl SessionStore {
    pub(super) fn new(
        access_token: SecretToken,
        max_failures: usize,
        window: Duration,
        lockout: Duration,
        session_ttl: Duration,
    ) -> Self {
        Self {
            access_token: Some(access_token),
            sessions: VecDeque::new(),
            handshake_rate_limiter: AuthRateLimiter::new(max_failures, window, lockout),
            cookie_rate_limiter: AuthRateLimiter::new(
                max_failures.max(MAX_COOKIE_FAILURES_PER_MINUTE),
                window,
                lockout,
            ),
            session_ttl,
        }
    }

    pub(super) fn purge_expired(&mut self, now: Instant) {
        let mut idx = 0;
        while idx < self.sessions.len() {
            if now >= self.sessions[idx].expires_at {
                if let Some(expired) = self.sessions.remove(idx) {
                    let _ = expired.revoked_tx.send(true);
                }
            } else {
                idx += 1;
            }
        }
    }

    pub(super) fn find_session(&mut self, cookie_val: &str, now: Instant) -> Option<WebSession> {
        self.purge_expired(now);
        // Scan every active session using constant-time equality so session lookup never short-circuits.
        let mut matched: Option<WebSession> = None;
        for sess in &self.sessions {
            if sess.id.ct_matches(cookie_val) {
                matched = Some(sess.clone());
            }
        }
        matched
    }

    pub(super) fn issue_session(&mut self, now: Instant) -> Result<WebSession, String> {
        self.purge_expired(now);
        let (revoked_tx, _) = watch::channel(false);
        let expires_at = now
            .checked_add(self.session_ttl)
            .unwrap_or_else(|| now + SESSION_ABSOLUTE_TTL);
        let session = WebSession {
            id: SecretToken::generate()?,
            csrf_token: SecretToken::generate()?,
            expires_at,
            revoked_tx: Arc::new(revoked_tx),
        };
        while self.sessions.len() >= MAX_ACTIVE_SESSIONS {
            if let Some(evicted) = self.sessions.pop_front() {
                let _ = evicted.revoked_tx.send(true);
            }
        }
        self.sessions.push_back(session.clone());
        Ok(session)
    }

    pub(super) fn generate_access_token(&mut self) -> Result<SecretToken, String> {
        let next = SecretToken::generate()?;
        self.access_token = Some(next.clone());
        Ok(next)
    }

    pub(super) fn rotate(&mut self) -> Result<SecretToken, String> {
        let next = SecretToken::generate()?;
        self.access_token = Some(next.clone());
        for sess in self.sessions.drain(..) {
            let _ = sess.revoked_tx.send(true);
        }
        self.handshake_rate_limiter.reset();
        self.cookie_rate_limiter.reset();
        Ok(next)
    }
}

pub(super) fn with_clear_session_cookie(mut resp: Response<PanelBody>) -> Response<PanelBody> {
    if let Ok(val) = HeaderValue::from_str(format_clear_session_set_cookie()) {
        resp.headers_mut().insert(header::SET_COOKIE, val);
    }
    resp
}

pub(super) fn handle_token_handshake(
    raw_query: Option<&str>,
    shared: &SharedServerState,
) -> Response<PanelBody> {
    let now = Instant::now();
    let mut store = lock_unpoisoned(&shared.sessions);
    if let Some(rem) = store.handshake_rate_limiter.lockout_remaining_secs(now) {
        return too_many_requests(rem);
    }
    let valid = match (store.access_token.as_ref(), extract_query_token(raw_query)) {
        (Some(expected), Some(candidate)) => expected.ct_matches(&candidate),
        _ => false,
    };
    if !valid {
        if let Some(rem) = store.handshake_rate_limiter.record_failure(now) {
            return too_many_requests(rem);
        }
        return json_error_response(StatusCode::UNAUTHORIZED, "Invalid access token.");
    }

    // Consume the one-time access token immediately upon successful exchange (Decision D38).
    let max_age_secs = store.session_ttl.as_secs().max(1);
    let Ok(session) = store.issue_session(now) else {
        return json_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to establish session.",
        );
    };
    store.access_token = None;
    let cookie_val = format_session_set_cookie(&session.id, max_age_secs);
    let Ok(cookie_header) = HeaderValue::from_str(&cookie_val) else {
        return empty_response(StatusCode::INTERNAL_SERVER_ERROR);
    };
    let redirect_target = extract_safe_next_redirect(raw_query);
    apply_security_headers(
        Response::builder()
            .status(StatusCode::FOUND)
            .header(header::LOCATION, redirect_target)
            .header(header::SET_COOKIE, cookie_header),
    )
    .body(PanelBody::Full(Full::new(Bytes::new())))
    .unwrap_or_else(|_| empty_response(StatusCode::INTERNAL_SERVER_ERROR))
}

pub(super) fn authenticate_cookie(
    headers: &http::HeaderMap,
    shared: &SharedServerState,
) -> Result<WebSession, Response<PanelBody>> {
    let now = Instant::now();
    let cookie_state = inspect_session_cookie(headers);
    if matches!(cookie_state, SessionCookiePresence::Absent) {
        // Missing credentials are not explicit auth attempts (Decision D39).
        return Err(json_error_response(
            StatusCode::UNAUTHORIZED,
            "Authentication required. Open the URL from the SpeedIA desktop app.",
        ));
    }

    let mut store = lock_unpoisoned(&shared.sessions);
    if let SessionCookiePresence::Present(ref cookie_val) = cookie_state
        && let Some(session) = store.find_session(cookie_val, now)
    {
        return Ok(session);
    }
    // SPD-06: Track stale/invalid cookies separately from token handshakes and instruct the
    // browser to clear the invalid cookie (`Max-Age=0`) so parallel UI fetches cannot self-lockout.
    if let Some(rem) = store.cookie_rate_limiter.lockout_remaining_secs(now) {
        return Err(with_clear_session_cookie(too_many_requests(rem)));
    }
    if let Some(rem) = store.cookie_rate_limiter.record_failure(now) {
        return Err(with_clear_session_cookie(too_many_requests(rem)));
    }
    Err(with_clear_session_cookie(json_error_response(
        StatusCode::UNAUTHORIZED,
        "Authentication required. Open the URL from the SpeedIA desktop app.",
    )))
}
