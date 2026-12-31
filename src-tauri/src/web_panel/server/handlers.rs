use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

use bytes::Bytes;
use http::{Request, Response, StatusCode, header};
use hyper::body::Incoming;
use speedia_core::profile::builtin_goal_for_id;
use speedia_engine::{EngineKind, EngineSettings, EngineStatus};
use tokio::sync::{broadcast, mpsc};

use crate::web_panel::dto::{
    WebLogsResponse, WebModelEntry, WebModelsResponse, WebProfileEntry, WebProfileSpeedSource,
    WebProfilesResponse, WebSessionResponse, WebStartEngineRequest,
};
use crate::web_panel::security::{
    MAX_SSE_CLIENTS, MAX_SSE_EVENT_BYTES, apply_security_headers, is_valid_opaque_id,
    validate_json_content_type,
};
use crate::{
    AppEngineState, WebPanelLaunchError, build_app_info, build_profile_catalog_for_state,
    launch_with_profile_for_web_panel, lifecycle_options_from_settings, scan_models_for_state,
    validate_ipc_local_path,
};

use super::http_io::{
    PanelBody, SseClientGuard, SseStreamBody, empty_response, json_error_response,
    json_ok_response, read_bounded_body,
};
use super::opaque_ids::normalize_path_key;
use super::sanitize::build_bounded_web_logs;
use super::sessions::WebSession;
use super::state::{SharedServerState, lock_unpoisoned};
use super::{
    MAX_SSE_CONSECUTIVE_FULL_DROPS, MAX_WEB_LOG_LINES, SSE_CHANNEL_CAPACITY, SSE_KEEPALIVE_INTERVAL,
};

pub(super) async fn handle_get_session(
    shared: Arc<SharedServerState>,
    session: WebSession,
) -> Response<PanelBody> {
    let shared_for_blocking = Arc::clone(&shared);
    let res = tokio::task::spawn_blocking(move || {
        let active_real = shared_for_blocking
            .app_state
            .load_profiles_synchronized()
            .resolve_active_profile_id();
        let active_opaque = {
            let mut reg = lock_unpoisoned(&shared_for_blocking.opaque_ids);
            reg.register_profile(&active_real)
        };
        WebSessionResponse {
            mode: "web",
            csrf_token: session.csrf_token.expose_secret().to_owned(),
            app_info: build_app_info(),
            active_profile_id: Some(active_opaque),
        }
    })
    .await;
    match res {
        Ok(dto) => json_ok_response(&dto),
        Err(_) => json_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Session lookup task interrupted.",
        ),
    }
}

pub(super) async fn handle_get_status(shared: Arc<SharedServerState>) -> Response<PanelBody> {
    let res = tokio::task::spawn_blocking(move || {
        let snap = shared.app_state.manager.snapshot();
        shared.sanitize_status(&snap)
    })
    .await;
    match res {
        Ok(dto) => json_ok_response(&dto),
        Err(_) => json_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Status lookup task interrupted.",
        ),
    }
}

pub(super) async fn handle_get_logs(shared: Arc<SharedServerState>) -> Response<PanelBody> {
    let res = tokio::task::spawn_blocking(move || {
        let settings = shared.app_state.load_settings_synchronized();
        shared.refresh_redaction_roots(&settings);
        let snap = shared.app_state.manager.logs_since(None, MAX_WEB_LOG_LINES);
        let lines = build_bounded_web_logs(&shared, &snap.lines);
        WebLogsResponse {
            lines,
            next_seq: snap.next_seq,
        }
    })
    .await;
    match res {
        Ok(dto) => json_ok_response(&dto),
        Err(_) => json_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Log retrieval task interrupted.",
        ),
    }
}

pub(super) async fn handle_get_models(shared: Arc<SharedServerState>) -> Response<PanelBody> {
    if shared.blocking_cancel.load(Ordering::SeqCst) {
        return json_error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "Local web panel is shutting down.",
        );
    }
    let scan_permit = match Arc::clone(&shared.model_scan_gate).try_acquire_owned() {
        Ok(permit) => permit,
        Err(_) => {
            return json_error_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "A model scan is already in progress. Try again shortly.",
            );
        }
    };
    let shared_for_blocking = Arc::clone(&shared);
    let scan_res = tokio::task::spawn_blocking(move || {
        // Hold the single-flight permit for the entire blocking scan, even if the HTTP client disconnects.
        let _scan_permit = scan_permit;
        let settings = shared_for_blocking.app_state.load_settings_synchronized();
        shared_for_blocking.refresh_redaction_roots(&settings);
        scan_models_for_state(
            &shared_for_blocking.app_state,
            &shared_for_blocking.blocking_cancel,
        )
    })
    .await;

    let scan = match scan_res {
        Ok(Ok(res)) => res,
        Ok(Err(err)) => {
            tracing::warn!("Web panel model scan error: {err}");
            return json_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not scan configured model folders.",
            );
        }
        Err(_) => {
            return json_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Model listing task interrupted.",
            );
        }
    };

    let mut reg = lock_unpoisoned(&shared.opaque_ids);
    let mut valid_keys = HashSet::with_capacity(scan.models.len());
    let models: Vec<WebModelEntry> = scan
        .models
        .into_iter()
        .map(|entry| {
            let path = Path::new(&entry.path);
            valid_keys.insert(normalize_path_key(path));
            let opaque_id = reg.register_model(path);
            WebModelEntry {
                id: opaque_id,
                name: entry.name,
                total_size_bytes: entry.total_size_bytes,
                architecture: entry.architecture,
                quantization_label: entry.quantization_label,
                parameter_label: entry.parameter_label,
                architecture_kind: entry.architecture_kind,
                max_context_tokens: entry.max_context_tokens,
                fit_max_context_tokens: entry.fit_max_context_tokens,
                multipart: entry.multipart,
                fit_status: entry.fit_status,
                fits: entry.fits,
                performance: entry.performance,
            }
        })
        .collect();
    reg.retain_models(&valid_keys);

    json_ok_response(&WebModelsResponse {
        models,
        scanned_at_unix_ms: scan.scanned_at_unix_ms,
    })
}

pub(super) fn compute_profile_speed_source(
    bench: Option<&speedia_core::profile::BenchResult>,
    builtin: bool,
    has_partial_cache: bool,
) -> WebProfileSpeedSource {
    match bench {
        None => WebProfileSpeedSource::None,
        Some(b) if b.is_estimated => WebProfileSpeedSource::Estimated,
        Some(_) if builtin && has_partial_cache => WebProfileSpeedSource::Partial,
        Some(_) => WebProfileSpeedSource::Measured,
    }
}

pub(super) async fn handle_get_profiles(shared: Arc<SharedServerState>) -> Response<PanelBody> {
    let shared_for_blocking = Arc::clone(&shared);
    let catalog_res = tokio::task::spawn_blocking(move || {
        let active_model = shared_for_blocking
            .app_state
            .manager
            .snapshot()
            .active_model;
        build_profile_catalog_for_state(
            &shared_for_blocking.app_state,
            active_model.as_deref(),
            None,
        )
    })
    .await;

    let catalog = match catalog_res {
        Ok(Ok(cat)) => cat,
        Ok(Err(err)) => {
            tracing::warn!("Web panel profile catalog error: {err}");
            return json_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not load profiles.",
            );
        }
        Err(_) => {
            return json_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Profile listing task interrupted.",
            );
        }
    };

    let has_partial_cache = catalog.partial_cache.is_some();
    let mut reg = lock_unpoisoned(&shared.opaque_ids);
    let mut valid_profiles = HashSet::with_capacity(catalog.profiles.len() + 1);
    valid_profiles.insert(catalog.active_profile_id.clone());
    let active_profile_id = reg.register_profile(&catalog.active_profile_id);
    let profiles: Vec<WebProfileEntry> = catalog
        .profiles
        .into_iter()
        .map(|resolved| {
            let p = resolved.profile;
            valid_profiles.insert(p.id.clone());
            let opaque_id = reg.register_profile(&p.id);
            let bench = p.bench_result;
            let speed_source =
                compute_profile_speed_source(bench.as_ref(), p.builtin, has_partial_cache);
            WebProfileEntry {
                id: opaque_id,
                name: p.name,
                goal: p.goal,
                builtin: p.builtin,
                description: p.description,
                bench_tg_tps: bench.as_ref().map(|b| b.tg_tokens_per_sec),
                bench_pp_tps: bench.as_ref().map(|b| b.pp_tokens_per_sec),
                is_estimated: bench.as_ref().is_some_and(|b| b.is_estimated),
                speed_source,
                ctx_size: p.config.ctx_size,
                threads: p.config.threads,
                gpu_layers: p.config.gpu_layers,
                cache_type_k: p.config.cache_type_k,
            }
        })
        .collect();
    reg.retain_profiles(&valid_profiles);

    json_ok_response(&WebProfilesResponse {
        active_profile_id,
        profiles,
        partial_cache: catalog.partial_cache,
    })
}

pub(super) fn is_model_path_in_configured_folders(model_path: &Path, folders: &[PathBuf]) -> bool {
    if validate_ipc_local_path(model_path, "model_path").is_err() {
        return false;
    }
    let Ok(model_meta) = std::fs::symlink_metadata(model_path) else {
        return false;
    };
    if speedia_core::models::is_symlink_or_junction(&model_meta)
        || !model_meta.file_type().is_file()
    {
        return false;
    }
    let Ok(canon_model) = std::fs::canonicalize(model_path) else {
        return false;
    };
    for folder in folders {
        let Ok(folder_meta) = std::fs::symlink_metadata(folder) else {
            continue;
        };
        if speedia_core::models::is_symlink_or_junction(&folder_meta)
            || !folder_meta.file_type().is_dir()
        {
            continue;
        }
        let Ok(canon_folder) = std::fs::canonicalize(folder) else {
            continue;
        };
        if !canon_model.starts_with(&canon_folder) {
            continue;
        }
        // Reject symlinks and NTFS junctions on any intermediate directory.
        let mut safe = true;
        let mut cursor = model_path.parent();
        while let Some(dir) = cursor {
            if let Ok(meta) = std::fs::symlink_metadata(dir) {
                if speedia_core::models::is_symlink_or_junction(&meta) {
                    safe = false;
                    break;
                }
            } else {
                safe = false;
                break;
            }
            if std::fs::canonicalize(dir).ok().as_ref() == Some(&canon_folder) {
                break;
            }
            cursor = dir.parent();
        }
        if safe {
            return true;
        }
    }
    false
}

/// Enforces Decision D34 on the server side: the local web panel only starts `llama.cpp`
/// and never switches engines or stops a running Ollama instance to launch another engine.
pub(super) fn validate_web_panel_start_engine(
    state: &AppEngineState,
    settings: &EngineSettings,
) -> Result<(), &'static str> {
    if settings.active_engine_kind == EngineKind::Ollama {
        return Err(
            "Ollama is currently selected, and the local web panel only starts llama.cpp. Switch the active engine to llama.cpp in the SpeedIA desktop app first.",
        );
    }
    let snap = state.manager.snapshot();
    let ollama_active = snap.engine_kind == EngineKind::Ollama
        && matches!(
            snap.status,
            EngineStatus::Starting | EngineStatus::Running { .. } | EngineStatus::Unhealthy { .. }
        );
    if ollama_active {
        return Err(
            "Ollama is currently running. Stop Ollama in the SpeedIA desktop app before starting llama.cpp from the local web panel.",
        );
    }
    Ok(())
}

/// Enforces Decision D40 and Invariant 26 on the server side: the local web panel controls
/// only `llama.cpp` and refuses to stop Ollama (whether preferred or running).
pub(super) fn validate_web_panel_stop_engine(
    engine_kind: EngineKind,
    engine_status: &EngineStatus,
    settings: &EngineSettings,
) -> Result<(), &'static str> {
    if settings.active_engine_kind == EngineKind::Ollama {
        return Err(
            "Ollama is currently selected, and the local web panel only controls llama.cpp. Stop Ollama in the SpeedIA desktop app.",
        );
    }
    let ollama_active = engine_kind == EngineKind::Ollama
        && matches!(
            engine_status,
            EngineStatus::Starting | EngineStatus::Running { .. } | EngineStatus::Unhealthy { .. }
        );
    if ollama_active {
        return Err(
            "Ollama is currently running. Stop Ollama in the SpeedIA desktop app instead of the local web panel.",
        );
    }
    Ok(())
}

pub(super) async fn handle_post_engine_start(
    req: Request<Incoming>,
    shared: Arc<SharedServerState>,
) -> Response<PanelBody> {
    if validate_json_content_type(req.headers()).is_err() {
        return json_error_response(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Content-Type must be application/json.",
        );
    }

    let body_bytes = match read_bounded_body(req, shared.body_read_timeout).await {
        Ok(b) => b,
        Err(resp) => return resp,
    };

    let payload: WebStartEngineRequest = match serde_json::from_slice(&body_bytes) {
        Ok(p) => p,
        Err(_) => {
            return json_error_response(
                StatusCode::BAD_REQUEST,
                "Invalid JSON body; expected opaque model_id and profile_id.",
            );
        }
    };

    if !is_valid_opaque_id(&payload.model_id, 'm') || !is_valid_opaque_id(&payload.profile_id, 'p')
    {
        return json_error_response(
            StatusCode::BAD_REQUEST,
            "Invalid opaque model_id or profile_id.",
        );
    }

    let (model_path, real_profile_id) = {
        let reg = lock_unpoisoned(&shared.opaque_ids);
        let Some(model_path) = reg.lookup_model_path(&payload.model_id) else {
            return json_error_response(
                StatusCode::BAD_REQUEST,
                "Unknown model_id; refresh the model list first.",
            );
        };
        let Some(real_profile_id) = reg.lookup_profile_real_id(&payload.profile_id) else {
            return json_error_response(
                StatusCode::BAD_REQUEST,
                "Unknown profile_id; refresh the profile list first.",
            );
        };
        (model_path, real_profile_id)
    };

    let shared_for_launch = Arc::clone(&shared);
    let model_path_for_check = model_path.clone();
    let profile_id_for_check = real_profile_id.clone();
    let launch_res = tokio::task::spawn_blocking(move || {
        let settings = shared_for_launch.app_state.load_settings_synchronized();
        shared_for_launch.refresh_redaction_roots(&settings);
        let options =
            lifecycle_options_from_settings(&settings, &shared_for_launch.app_state.system_guard);
        launch_with_profile_for_web_panel(
            &shared_for_launch.app_state,
            &real_profile_id,
            &model_path,
            options,
            move |state, current_settings| {
                validate_web_panel_start_engine(state, current_settings)
                    .map_err(WebPanelLaunchError::Policy)?;
                if !is_model_path_in_configured_folders(
                    &model_path_for_check,
                    &current_settings.model_folders,
                ) {
                    return Err(WebPanelLaunchError::BadRequest(
                        "Selected model is no longer inside a configured model folder; refresh the model list.",
                    ));
                }
                if builtin_goal_for_id(&profile_id_for_check).is_none() {
                    let exists = {
                        let _pg = lock_unpoisoned(&state.profiles_io_lock);
                        state
                            .load_profiles_checked()
                            .custom_profiles
                            .iter()
                            .any(|p| p.id == profile_id_for_check)
                    };
                    if !exists {
                        return Err(WebPanelLaunchError::BadRequest(
                            "Selected profile no longer exists; refresh the profile list.",
                        ));
                    }
                }
                Ok(())
            },
        )
    })
    .await;

    match launch_res {
        Ok(Ok(snap)) => {
            let status_dto = shared.sanitize_status(&snap);
            json_ok_response(&status_dto)
        }
        Ok(Err(WebPanelLaunchError::BadRequest(msg))) => {
            tracing::warn!("Web panel engine start rejected by ID revalidation: {msg}");
            json_error_response(StatusCode::BAD_REQUEST, msg)
        }
        Ok(Err(WebPanelLaunchError::Policy(msg))) => {
            tracing::warn!("Web panel engine start rejected by engine policy: {msg}");
            json_error_response(StatusCode::CONFLICT, msg)
        }
        Ok(Err(WebPanelLaunchError::Launch(err))) => {
            tracing::warn!("Web panel engine start rejected/failed: {err}");
            // Never leak local file paths or tokens in HTTP error responses.
            json_error_response(
                StatusCode::CONFLICT,
                "Could not start inference engine with the selected model and profile. Check the SpeedIA desktop app for details.",
            )
        }
        Err(_) => json_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Engine launch task interrupted.",
        ),
    }
}

pub(super) async fn handle_post_engine_stop(
    req: Request<Incoming>,
    shared: Arc<SharedServerState>,
) -> Response<PanelBody> {
    if validate_json_content_type(req.headers()).is_err() {
        return json_error_response(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Content-Type must be application/json.",
        );
    }

    let body_bytes = match read_bounded_body(req, shared.body_read_timeout).await {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    if !body_bytes.is_empty() && body_bytes.as_ref().trim_ascii() != b"{}" {
        return json_error_response(
            StatusCode::BAD_REQUEST,
            "Unexpected request body for engine stop.",
        );
    }

    let shared_for_stop = Arc::clone(&shared);
    let stop_res = tokio::task::spawn_blocking(move || {
        let _coord = lock_unpoisoned(&shared_for_stop.app_state.engine_lifecycle_coord);
        let settings = {
            let _sg = lock_unpoisoned(&shared_for_stop.app_state.settings_io_lock);
            shared_for_stop.app_state.load_settings_checked()
        };
        let mut policy_err: Option<&'static str> = None;
        let res =
            shared_for_stop
                .app_state
                .manager
                .stop_if_allowed(|engine_kind, engine_status| {
                    if let Err(msg) =
                        validate_web_panel_stop_engine(engine_kind, engine_status, &settings)
                    {
                        policy_err = Some(msg);
                        return Err(msg.to_owned());
                    }
                    Ok(())
                });
        match (policy_err, res) {
            (Some(msg), _) => Err(WebPanelLaunchError::Policy(msg)),
            (None, Ok(snap)) => Ok(snap),
            (None, Err(err)) => Err(WebPanelLaunchError::Launch(err.to_string())),
        }
    })
    .await;
    match stop_res {
        Ok(Ok(snap)) => json_ok_response(&shared.sanitize_status(&snap)),
        Ok(Err(WebPanelLaunchError::BadRequest(msg))) => {
            json_error_response(StatusCode::BAD_REQUEST, msg)
        }
        Ok(Err(WebPanelLaunchError::Policy(msg))) => {
            tracing::warn!("Web panel engine stop rejected by engine policy: {msg}");
            json_error_response(StatusCode::CONFLICT, msg)
        }
        Ok(Err(WebPanelLaunchError::Launch(err))) => {
            tracing::warn!("Web panel engine stop failed: {err}");
            json_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not stop the inference engine.",
            )
        }
        Err(_) => json_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Engine stop task interrupted.",
        ),
    }
}

pub(super) async fn handle_sse_events(
    shared: Arc<SharedServerState>,
    session: WebSession,
) -> Response<PanelBody> {
    let mut session_revoked_rx = session.revoked_tx.subscribe();
    let expires_at = session.expires_at;
    if Instant::now() >= expires_at || *session_revoked_rx.borrow() {
        return json_error_response(StatusCode::UNAUTHORIZED, "Session expired or revoked.");
    }

    // Atomically reserve an SSE client slot under MAX_SSE_CLIENTS.
    let reserved = shared
        .sse_clients
        .try_update(Ordering::SeqCst, Ordering::SeqCst, |curr| {
            if curr < MAX_SSE_CLIENTS {
                Some(curr.saturating_add(1))
            } else {
                None
            }
        });
    if reserved.is_err() {
        return json_error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "Too many active event stream clients.",
        );
    }

    shared.app_state.telemetry.add_web_client();
    let guard = SseClientGuard {
        shared: Arc::clone(&shared),
    };

    let (tx, rx) = mpsc::channel::<Bytes>(SSE_CHANNEL_CAPACITY);
    let mut event_rx = shared.sse_tx.subscribe();
    let mut gen_rx = shared.generation_tx.subscribe();
    let shared_for_init = Arc::clone(&shared);
    let initial_status = tokio::task::spawn_blocking(move || {
        shared_for_init.sanitize_status(&shared_for_init.app_state.manager.snapshot())
    })
    .await
    .ok();
    let expiry_sleep = tokio::time::sleep_until(tokio::time::Instant::from_std(expires_at));

    tokio::spawn(async move {
        tokio::pin!(expiry_sleep);
        let _ = tx.try_send(Bytes::from_static(b": connected\n\n"));
        if let Some(status) = initial_status
            && let Ok(json) = serde_json::to_string(&status)
            && json.len() <= MAX_SSE_EVENT_BYTES
        {
            let frame = format!("event: engine_status\ndata: {json}\n\n");
            let _ = tx.try_send(Bytes::from(frame));
        }

        let mut keepalive = tokio::time::interval(SSE_KEEPALIVE_INTERVAL);
        keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        keepalive.tick().await;
        let mut consecutive_full_drops: u8 = 0;

        loop {
            tokio::select! {
                biased;
                _ = tx.closed() => break,
                changed = gen_rx.changed() => {
                    let _ = changed;
                    break;
                }
                changed = session_revoked_rx.changed() => {
                    let _ = changed;
                    if *session_revoked_rx.borrow() {
                        break;
                    }
                }
                _ = &mut expiry_sleep => {
                    break;
                }
                ev = event_rx.recv() => {
                    match ev {
                        Ok(item) => {
                            if item.json_data.len() <= MAX_SSE_EVENT_BYTES {
                                let frame = format!("event: {}\ndata: {}\n\n", item.event_name, item.json_data);
                                match tx.try_send(Bytes::from(frame)) {
                                    Ok(()) => consecutive_full_drops = 0,
                                    Err(mpsc::error::TrySendError::Closed(_)) => break,
                                    Err(mpsc::error::TrySendError::Full(_)) => {
                                        consecutive_full_drops = consecutive_full_drops.saturating_add(1);
                                        if consecutive_full_drops >= MAX_SSE_CONSECUTIVE_FULL_DROPS {
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
                _ = keepalive.tick() => {
                    match tx.try_send(Bytes::from_static(b": keepalive\n\n")) {
                        Ok(()) => consecutive_full_drops = 0,
                        Err(mpsc::error::TrySendError::Closed(_))
                        | Err(mpsc::error::TrySendError::Full(_)) => break,
                    }
                }
            }
        }
    });

    apply_security_headers(
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/event-stream; charset=utf-8")
            .header("x-accel-buffering", "no"),
    )
    .body(PanelBody::Stream(SseStreamBody { rx, _guard: guard }))
    .unwrap_or_else(|_| empty_response(StatusCode::INTERNAL_SERVER_ERROR))
}
