use speedia_engine::TelemetrySnapshot;

use crate::state::AppEngineState;

#[tauri::command]
pub(crate) fn set_telemetry_panel_visible(
    state: tauri::State<'_, AppEngineState>,
    visible: bool,
) -> TelemetrySnapshot {
    state.telemetry.set_panel_visible(visible)
}

#[tauri::command]
pub(crate) fn get_telemetry_snapshot(state: tauri::State<'_, AppEngineState>) -> TelemetrySnapshot {
    state.telemetry.snapshot()
}
