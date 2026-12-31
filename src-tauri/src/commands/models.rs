use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use speedia_core::models::{
    MAX_MODEL_FOLDERS, MAX_MODEL_PATH_LEN, ModelScanOptions, ModelScanResult,
    is_symlink_or_junction, scan_model_folders, validate_local_scan_path,
};
use speedia_engine::resolve_active_server_binary;
use tauri_plugin_dialog::DialogExt;

use crate::commands::hardware::collect_hardware_for_platform;
use crate::state::{AppEngineState, lock_unpoisoned};
use crate::tray::TrayLanguage;
use crate::validation::validate_ipc_local_path;

pub(crate) fn normalize_folder_compare_key(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim_end_matches(['\\', '/']);
    if cfg!(windows) {
        trimmed.replace('/', "\\").to_ascii_lowercase()
    } else {
        trimmed.to_owned()
    }
}

pub(crate) fn validate_model_folder_candidate(folder: &Path) -> Result<PathBuf, String> {
    validate_local_scan_path(folder)?;
    validate_ipc_local_path(folder, "model_folder")?;
    let meta = std::fs::symlink_metadata(folder)
        .map_err(|err| format!("Cannot access folder '{}': {err}", folder.display()))?;
    if is_symlink_or_junction(&meta) {
        return Err(
            "Symbolic links and directory junctions cannot be added as model folders.".to_owned(),
        );
    }
    if !meta.is_dir() {
        return Err(format!("'{}' is not a directory.", folder.display()));
    }
    Ok(folder.to_path_buf())
}

/// Persists a validated local model folder in `engine.json` and scans configured folders.
pub fn add_model_folder_for_state(
    state: &AppEngineState,
    folder: &Path,
) -> Result<ModelScanResult, String> {
    let validated = validate_model_folder_candidate(folder)?;
    let new_key = normalize_folder_compare_key(&validated);
    {
        let _guard = lock_unpoisoned(&state.settings_io_lock);
        let mut settings = state.load_settings_checked();
        let already_exists = settings
            .model_folders
            .iter()
            .any(|existing| normalize_folder_compare_key(existing) == new_key);
        if !already_exists {
            if settings.model_folders.len() >= MAX_MODEL_FOLDERS {
                return Err(format!(
                    "You can configure at most {MAX_MODEL_FOLDERS} model folders."
                ));
            }
            settings.model_folders.push(validated);
            state.save_settings_checked(&settings)?;
        }
    }
    let cancel = Arc::new(AtomicBool::new(false));
    scan_models_for_state(state, &cancel)
}

/// Removes an already-configured model folder from `engine.json` (never touching the filesystem
/// with an arbitrary frontend string) and refreshes the scanned model list.
pub fn remove_model_folder_for_state(
    state: &AppEngineState,
    folder: &str,
) -> Result<ModelScanResult, String> {
    let trimmed = folder.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_MODEL_PATH_LEN {
        return Err("Invalid model folder identifier.".to_owned());
    }
    if trimmed.chars().any(char::is_control) {
        return Err("Invalid model folder identifier.".to_owned());
    }
    let target_key = normalize_folder_compare_key(Path::new(trimmed));
    {
        let _guard = lock_unpoisoned(&state.settings_io_lock);
        let mut settings = state.load_settings_checked();
        let before = settings.model_folders.len();
        settings
            .model_folders
            .retain(|existing| normalize_folder_compare_key(existing) != target_key);
        if settings.model_folders.len() != before {
            state.save_settings_checked(&settings)?;
        }
    }
    let cancel = Arc::new(AtomicBool::new(false));
    scan_models_for_state(state, &cancel)
}

/// Scans all configured model folders under D14 limits, reusing `model_scan_cache.json`
/// for unchanged files and resolving live memory fit + D15 benchmark/estimated performance.
pub fn scan_models_for_state(
    state: &AppEngineState,
    cancel: &AtomicBool,
) -> Result<ModelScanResult, String> {
    let settings = state.load_settings_checked();
    let folders = settings.model_folders;

    let resolved_bin = resolve_active_server_binary(&state.paths, None).ok();
    let probed = resolved_bin
        .as_deref()
        .and_then(|bin| state.manager.probe_cached(bin).ok());
    let cache_identity =
        state.resolve_bench_cache_identity(resolved_bin.as_deref(), probed.as_ref());
    let hardware = collect_hardware_for_platform(
        state.platform.as_ref(),
        &state.paths,
        resolved_bin.as_deref(),
    );

    let bench_cache = {
        let _guard = lock_unpoisoned(&state.bench_io_lock);
        state.load_bench_cache_checked()
    };

    let mut scan_cache = {
        let _guard = lock_unpoisoned(&state.models_io_lock);
        state.load_model_scan_cache_checked()
    };

    let options = ModelScanOptions {
        engine_version: cache_identity.engine_version,
        engine_backends: cache_identity.engine_backends,
        ..ModelScanOptions::default()
    };

    let result = scan_model_folders(
        &folders,
        &hardware,
        &bench_cache,
        &mut scan_cache,
        &options,
        cancel,
    );

    if !result.cancelled {
        let _guard = lock_unpoisoned(&state.models_io_lock);
        if let Err(err) = state.save_model_scan_cache_checked(&scan_cache) {
            tracing::warn!("Failed to persist model_scan_cache.json: {err}");
        }
    }

    Ok(result)
}

pub(crate) fn begin_new_model_scan_token(state: &AppEngineState) -> Arc<AtomicBool> {
    let next = Arc::new(AtomicBool::new(false));
    let mut guard = lock_unpoisoned(&state.scan_cancel);
    if let Some(prev) = guard.replace(Arc::clone(&next)) {
        prev.store(true, Ordering::Relaxed);
    }
    next
}

#[tauri::command]
pub(crate) async fn add_model_folder(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
) -> Result<Option<ModelScanResult>, String> {
    let temp_state = state.inner().clone();
    let lang = *lock_unpoisoned(&state.ui_language);
    let title = match lang {
        TrayLanguage::Es => "Seleccionar carpeta de modelos GGUF",
        TrayLanguage::En => "Select GGUF Models Folder",
    };
    tauri::async_runtime::spawn_blocking(move || {
        let Some(selected) = app_handle
            .dialog()
            .file()
            .set_title(title)
            .blocking_pick_folder()
        else {
            return Ok(None);
        };
        let path = selected
            .into_path()
            .map_err(|err| format!("Unsupported folder path returned by dialog: {err}"))?;
        add_model_folder_for_state(&temp_state, &path).map(Some)
    })
    .await
    .map_err(|err| format!("Add model folder task failed: {err}"))?
}

#[tauri::command]
pub(crate) async fn remove_model_folder(
    state: tauri::State<'_, AppEngineState>,
    folder: String,
) -> Result<ModelScanResult, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        remove_model_folder_for_state(&temp_state, &folder)
    })
    .await
    .map_err(|err| format!("Remove model folder task failed: {err}"))?
}

#[tauri::command]
pub(crate) async fn scan_models(
    state: tauri::State<'_, AppEngineState>,
) -> Result<ModelScanResult, String> {
    let temp_state = state.inner().clone();
    let cancel = begin_new_model_scan_token(&temp_state);
    tauri::async_runtime::spawn_blocking(move || scan_models_for_state(&temp_state, &cancel))
        .await
        .map_err(|err| format!("Model scan task failed: {err}"))?
}

#[tauri::command]
pub(crate) async fn list_models(
    state: tauri::State<'_, AppEngineState>,
) -> Result<ModelScanResult, String> {
    let temp_state = state.inner().clone();
    let cancel = begin_new_model_scan_token(&temp_state);
    tauri::async_runtime::spawn_blocking(move || scan_models_for_state(&temp_state, &cancel))
        .await
        .map_err(|err| format!("Model list task failed: {err}"))?
}
