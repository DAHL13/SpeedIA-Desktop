use crate::state::{AppEngineState, lock_unpoisoned};
use crate::web_panel::dto::WebPanelStatusSnapshot;

/// Persists web panel enablement and optional fixed port (NEVER the secret token) and starts/stops the server.
///
/// Rejects fixed ports that collide with configured engine ports and rolls back the running
/// server state if persisting `engine.json` fails (SPD-08).
pub fn configure_web_panel_for_state(
    state: &AppEngineState,
    enabled: bool,
    port: Option<u16>,
) -> Result<WebPanelStatusSnapshot, String> {
    if port == Some(0) {
        return Err(
            "Web panel port must be between 1 and 65535 (or empty for automatic port).".to_owned(),
        );
    }

    if enabled && let Some(fixed_port) = port {
        let current = state.load_settings_synchronized();
        if fixed_port == current.port || fixed_port == current.ollama_port {
            return Err(format!(
                "Web panel port {fixed_port} conflicts with a configured engine port (llama.cpp: {}, Ollama: {}). Choose a different port.",
                current.port, current.ollama_port
            ));
        }
    }

    let prev = state.web_panel.snapshot();
    let snap = if enabled {
        state.web_panel.start(state.clone(), port)?
    } else {
        state.web_panel.stop()
    };

    let persist_res = {
        let _guard = lock_unpoisoned(&state.settings_io_lock);
        let mut settings = state.load_settings_checked();
        settings.web_panel_enabled = enabled;
        settings.web_panel_port = port;
        state.save_settings_checked(&settings)
    };

    if let Err(err) = persist_res {
        // Roll back runtime web panel state so it stays consistent with disk.
        if prev.running {
            let _ = state.web_panel.start(state.clone(), prev.configured_port);
        } else {
            let _ = state.web_panel.stop();
        }
        return Err(err);
    }

    Ok(snap)
}

#[tauri::command]
pub(crate) fn get_web_panel_status(
    state: tauri::State<'_, AppEngineState>,
) -> WebPanelStatusSnapshot {
    state.web_panel.snapshot()
}

#[tauri::command]
pub(crate) async fn configure_web_panel(
    state: tauri::State<'_, AppEngineState>,
    enabled: bool,
    port: Option<u16>,
) -> Result<WebPanelStatusSnapshot, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        configure_web_panel_for_state(&temp_state, enabled, port)
    })
    .await
    .map_err(|err| format!("Web panel configuration task failed: {err}"))?
}

#[tauri::command]
pub(crate) fn generate_web_panel_link(
    state: tauri::State<'_, AppEngineState>,
) -> Result<WebPanelStatusSnapshot, String> {
    state.web_panel.generate_access_link()
}

#[tauri::command]
pub(crate) fn generate_web_panel_chat_link(
    state: tauri::State<'_, AppEngineState>,
) -> Result<String, String> {
    state.web_panel.generate_chat_link()
}

#[tauri::command]
pub(crate) fn rotate_web_panel_token(
    state: tauri::State<'_, AppEngineState>,
) -> Result<WebPanelStatusSnapshot, String> {
    state.web_panel.rotate_token()
}
