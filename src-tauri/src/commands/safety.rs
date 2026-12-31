use std::sync::Arc;

use speedia_core::restore::ProcessPriority;
use speedia_engine::EngineStatus;
use speedia_platform::{RecoveryReport, SystemSafetySnapshot};
use tauri::Emitter;

use crate::state::{AppEngineState, lock_unpoisoned};
use crate::tray::TrayLanguage;
use crate::tray_actions::tray_entries_from_store;

#[tauri::command]
pub(crate) async fn get_system_safety_status(
    state: tauri::State<'_, AppEngineState>,
) -> Result<SystemSafetySnapshot, String> {
    let guard = Arc::clone(&state.system_guard);
    tauri::async_runtime::spawn_blocking(move || guard.snapshot())
        .await
        .map_err(|err| format!("System safety query failed: {err}"))
}

#[tauri::command]
pub(crate) async fn update_system_safety_settings(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
    switch_power_plan: bool,
    switch_power_plan_on_battery: Option<bool>,
    process_priority: ProcessPriority,
    dry_run: bool,
) -> Result<SystemSafetySnapshot, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let engine_active = matches!(
            temp_state.manager.snapshot().status,
            EngineStatus::Starting | EngineStatus::Running { .. } | EngineStatus::Unhealthy { .. }
        );
        if engine_active && dry_run != temp_state.system_guard.is_dry_run() {
            return Err(
                "Stop the running inference server before changing dry-run mode.".to_owned(),
            );
        }
        let allow_on_battery = {
            let _guard = lock_unpoisoned(&temp_state.settings_io_lock);
            let mut settings = temp_state.load_settings_checked();
            let allow_on_battery =
                switch_power_plan_on_battery.unwrap_or(settings.switch_power_plan_on_battery);
            settings.switch_power_plan = switch_power_plan;
            settings.switch_power_plan_on_battery = allow_on_battery;
            settings.process_priority = process_priority;
            settings.system_dry_run = dry_run;
            temp_state.save_settings_checked(&settings)?;
            allow_on_battery
        };
        temp_state.system_guard.set_preferences(
            switch_power_plan,
            allow_on_battery,
            process_priority,
            dry_run,
        );
        let snap = temp_state.system_guard.snapshot();
        let _ = app_handle.emit("system://safety-updated", &snap);
        Ok(snap)
    })
    .await
    .map_err(|err| format!("Failed to update safety settings: {err}"))?
}

#[tauri::command]
pub(crate) async fn run_startup_recovery(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
) -> Result<RecoveryReport, String> {
    let guard = Arc::clone(&state.system_guard);
    tauri::async_runtime::spawn_blocking(move || {
        let report = guard.recover_on_startup();
        let _ = app_handle.emit("system://safety-updated", guard.snapshot());
        report
    })
    .await
    .map_err(|err| format!("Startup recovery task failed: {err}"))
}

#[tauri::command]
pub(crate) fn dismiss_recovery_notice(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
) -> SystemSafetySnapshot {
    state.system_guard.dismiss_recovery_notice();
    let snap = state.system_guard.snapshot();
    let _ = app_handle.emit("system://safety-updated", &snap);
    snap
}

#[tauri::command]
pub(crate) fn get_quarantine_notices(state: tauri::State<'_, AppEngineState>) -> Vec<String> {
    state.quarantine_notices()
}

#[tauri::command]
pub(crate) fn dismiss_quarantine_notices(state: tauri::State<'_, AppEngineState>) {
    state.dismiss_quarantine_notices();
}

#[tauri::command]
pub(crate) fn clear_dry_run_log(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
) -> SystemSafetySnapshot {
    state.system_guard.clear_dry_run_log();
    let snap = state.system_guard.snapshot();
    let _ = app_handle.emit("system://safety-updated", &snap);
    snap
}

#[tauri::command]
pub(crate) fn set_ui_language(state: tauri::State<'_, AppEngineState>, lang: String) {
    let parsed = TrayLanguage::from_code(&lang);
    *lock_unpoisoned(&state.ui_language) = parsed;
    let status = state.manager.snapshot().status;
    let store = state.load_profiles_checked();
    let active_id = store.resolve_active_profile_id();
    let entries = tray_entries_from_store(&store);
    if let Ok(guard) = state.tray.lock()
        && let Some(tray) = guard.as_ref()
    {
        let modified_plan = state.system_guard.active_modified_power_plan_name();
        tray.set_language(
            parsed,
            status,
            Some(active_id),
            Some(entries),
            modified_plan,
        );
    }
}

#[tauri::command]
pub(crate) fn get_onboarding_completed(state: tauri::State<'_, AppEngineState>) -> bool {
    state.load_settings_checked().onboarding_completed
}

#[tauri::command]
pub(crate) async fn set_onboarding_completed(
    state: tauri::State<'_, AppEngineState>,
    completed: bool,
) -> Result<bool, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = lock_unpoisoned(&temp_state.settings_io_lock);
        let mut settings = temp_state.load_settings_checked();
        settings.onboarding_completed = completed;
        temp_state.save_settings_checked(&settings)?;
        Ok(completed)
    })
    .await
    .map_err(|err| format!("Failed to update onboarding status: {err}"))?
}
