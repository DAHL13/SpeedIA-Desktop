use std::path::Path;
use std::sync::atomic::Ordering;

use speedia_core::OptimizationGoal;
use speedia_core::gguf::read_model_info;
use speedia_core::profile::{
    BUILTIN_PROFILE_LIGHTWEIGHT_ID, ProfileStore, builtin_goal_for_id, builtin_id_for_goal,
};
use speedia_core::restore::ProcessPriority;
use speedia_engine::{
    EngineKind, EngineRuntimeSnapshot, EngineStatus, discover_ollama_binary,
    resolve_active_server_binary,
};
use tauri::{Emitter, Manager};

use crate::commands::engine::lifecycle_options_from_settings;
use crate::commands::hardware::collect_hardware_for_platform;
use crate::commands::ollama::resolve_profile_ollama_config;
use crate::commands::profiles::resolve_profile_launch_config;
use crate::commands::tuner::find_cached_tuner_report;
use crate::dto::ProfileChangedEvent;
use crate::state::{AppEngineState, lock_unpoisoned};
use crate::tray::TrayProfileEntry;

pub(crate) fn tray_entries_from_store(store: &ProfileStore) -> Vec<TrayProfileEntry> {
    let mut entries = vec![
        TrayProfileEntry {
            id: speedia_core::profile::BUILTIN_PROFILE_FAST_ID.to_owned(),
            name: "Fast".to_owned(),
            builtin: true,
        },
        TrayProfileEntry {
            id: speedia_core::profile::BUILTIN_PROFILE_LONG_CONTEXT_ID.to_owned(),
            name: "Long Context".to_owned(),
            builtin: true,
        },
        TrayProfileEntry {
            id: speedia_core::profile::BUILTIN_PROFILE_LIGHTWEIGHT_ID.to_owned(),
            name: "Lightweight".to_owned(),
            builtin: true,
        },
    ];
    for custom in &store.custom_profiles {
        entries.push(TrayProfileEntry {
            id: custom.id.clone(),
            name: custom.name.clone(),
            builtin: false,
        });
    }
    entries
}

pub(crate) fn sync_tray_from_state(state: &AppEngineState, store: &ProfileStore) {
    if state.exiting.load(Ordering::SeqCst) {
        return;
    }
    let tray_opt = state.tray.lock().ok().and_then(|g| g.as_ref().cloned());
    if let Some(tray) = tray_opt {
        let status = state.manager.snapshot().status;
        let modified_plan = state.system_guard.active_modified_power_plan_name();
        let active_id = store.resolve_active_profile_id();
        let entries = tray_entries_from_store(store);
        tauri::async_runtime::spawn_blocking(move || {
            tray.sync_state(
                &status,
                Some(&active_id),
                Some(&entries),
                modified_plan.as_deref(),
            );
        });
    }
}

/// Returns `true` only when the last recorded engine binary matches the user's currently selected engine kind.
pub(crate) fn tray_should_restart_last_engine(
    snap: &EngineRuntimeSnapshot,
    preferred: EngineKind,
) -> bool {
    snap.binary_path.is_some() && snap.engine_kind == preferred
}

pub(crate) fn resolve_lightweight_priority_override(
    state: &AppEngineState,
    canonical: &str,
    model_path: &Path,
    bin: &Path,
) -> Option<ProcessPriority> {
    if canonical != BUILTIN_PROFILE_LIGHTWEIGHT_ID {
        return None;
    }
    let model_info = read_model_info(model_path).ok()?;
    let probed = state.manager.probe_cached(bin).ok();
    let cache_identity = state.resolve_bench_cache_identity(Some(bin), probed.as_ref());
    let hw = collect_hardware_for_platform(state.platform.as_ref(), &state.paths, Some(bin));
    let report = find_cached_tuner_report(state, &hw, &model_info, &cache_identity)?;
    let light = report
        .profiles
        .iter()
        .find(|p| p.profile.goal == OptimizationGoal::Lightweight)?;
    if light.recommended_priority == ProcessPriority::Normal {
        Some(ProcessPriority::Normal)
    } else {
        None
    }
}

/// Switches the active profile from the system tray menu, restarting an active engine if running.
pub fn switch_profile_from_tray(app_handle: &tauri::AppHandle<tauri::Wry>, profile_id: &str) {
    let state = app_handle.state::<AppEngineState>();
    let (store, canonical) = {
        let _guard = lock_unpoisoned(&state.profiles_io_lock);
        let mut store = state.load_profiles_checked();
        let canonical = if let Some(goal) = builtin_goal_for_id(profile_id) {
            builtin_id_for_goal(goal).to_owned()
        } else if store.custom_profiles.iter().any(|p| p.id == profile_id) {
            profile_id.to_owned()
        } else {
            return;
        };
        store.active_profile_id = canonical.clone();
        if let Err(err) = state.save_profiles_checked(&store) {
            tracing::warn!("Failed to persist active profile from tray: {err}");
            return;
        }
        (store, canonical)
    };

    let snap = state.manager.snapshot();
    let is_active = matches!(
        snap.status,
        EngineStatus::Starting | EngineStatus::Running { .. } | EngineStatus::Unhealthy { .. }
    );
    let mut restarted = false;
    if is_active && !state.tuner.is_running() {
        let _coord = lock_unpoisoned(&state.engine_lifecycle_coord);
        if !state.tuner.is_running() {
            let settings = state.load_settings_synchronized();
            let options = lifecycle_options_from_settings(&settings, &state.system_guard);
            if snap.engine_kind == EngineKind::Ollama {
                let model_name = snap
                    .active_model
                    .as_deref()
                    .map(|p| p.to_string_lossy().into_owned())
                    .filter(|s| !s.is_empty());
                if let Some(bin) = snap.binary_path.as_deref()
                    && let Ok(cfg) =
                        resolve_profile_ollama_config(&state, &canonical, model_name.as_deref())
                    && state
                        .manager
                        .start_ollama(bin, cfg, model_name, options)
                        .is_ok()
                {
                    restarted = true;
                }
            } else if let (Some(bin), Some(model)) =
                (snap.binary_path.as_deref(), snap.active_model.as_deref())
                && let Ok(cfg) = resolve_profile_launch_config(&state, &canonical, model, bin)
            {
                let mut opts = options;
                if let Some(prio) =
                    resolve_lightweight_priority_override(&state, &canonical, model, bin)
                {
                    opts.system_tuning.process_priority = prio;
                }
                if state.manager.start(bin, cfg, opts).is_ok() {
                    restarted = true;
                }
            }
        }
    }

    let tray_opt = state.tray.lock().ok().and_then(|g| g.as_ref().cloned());
    if let Some(tray) = tray_opt {
        let entries = tray_entries_from_store(&store);
        let modified_plan = state.system_guard.active_modified_power_plan_name();
        tray.sync_state(
            &state.manager.snapshot().status,
            Some(&canonical),
            Some(&entries),
            modified_plan.as_deref(),
        );
    }

    state
        .web_panel
        .broadcast_profile_changed(&canonical, restarted);
    let _ = app_handle.emit(
        "profiles://active-changed",
        ProfileChangedEvent {
            active_profile_id: canonical,
            restarted,
        },
    );
}

/// Launches the engine from the system tray using the last used model and active profile.
pub fn launch_active_profile_from_tray(app_handle: &tauri::AppHandle<tauri::Wry>) -> bool {
    let state = app_handle.state::<AppEngineState>();
    let _coord = lock_unpoisoned(&state.engine_lifecycle_coord);
    if state.tuner.is_running() {
        tracing::warn!("Skipped tray engine launch while autotuner is running");
        return false;
    }
    let settings = state.load_settings_synchronized();
    let store = state.load_profiles_synchronized();
    let active_id = store.resolve_active_profile_id();
    let options = lifecycle_options_from_settings(&settings, &state.system_guard);

    if settings.active_engine_kind == EngineKind::Ollama {
        let Some(bin) = discover_ollama_binary(settings.ollama_binary_path.as_deref()) else {
            return false;
        };
        let model_name = settings.ollama_model.clone();
        let Ok(cfg) = resolve_profile_ollama_config(&state, &active_id, model_name.as_deref())
        else {
            return false;
        };
        return state
            .manager
            .start_ollama(&bin, cfg, model_name, options)
            .is_ok();
    }

    let Some(model_path) = settings.last_model_path.as_ref().filter(|p| p.is_file()) else {
        return false;
    };
    let Ok(bin) = resolve_active_server_binary(&state.paths, None) else {
        return false;
    };
    let Ok(cfg) = resolve_profile_launch_config(&state, &active_id, model_path, &bin) else {
        return false;
    };
    let mut opts = options;
    if let Some(prio) = resolve_lightweight_priority_override(&state, &active_id, model_path, &bin)
    {
        opts.system_tuning.process_priority = prio;
    }
    state.manager.start(&bin, cfg, opts).is_ok()
}
