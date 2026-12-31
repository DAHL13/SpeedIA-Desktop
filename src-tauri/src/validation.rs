use std::path::{Path, PathBuf};

use speedia_core::profile::is_valid_profile_id;
use speedia_core::tuner::{DEFAULT_TIME_BUDGET_SECS, MAX_TIME_BUDGET_SECS, MIN_TIME_BUDGET_SECS};
use speedia_engine::{SpeediaPaths, validate_local_path};

pub(crate) const MAX_ENGINE_LOGS_LIMIT: usize = 2_000;

pub(crate) fn validate_ipc_profile_id(profile_id: &str) -> Result<(), String> {
    if !is_valid_profile_id(profile_id) {
        return Err(
            "Invalid profile_id: must contain only [A-Za-z0-9:_-] (max 80 chars).".to_owned(),
        );
    }
    Ok(())
}

pub(crate) fn resolve_tuner_budget_secs(raw: Option<u64>) -> Result<u64, String> {
    let secs = raw.unwrap_or(DEFAULT_TIME_BUDGET_SECS);
    if !(MIN_TIME_BUDGET_SECS..=MAX_TIME_BUDGET_SECS).contains(&secs) {
        return Err(format!(
            "time_budget_secs must be within {MIN_TIME_BUDGET_SECS}..={MAX_TIME_BUDGET_SECS}, got {secs}."
        ));
    }
    Ok(secs)
}

pub(crate) fn validate_ipc_local_path(path: &Path, label: &str) -> Result<(), String> {
    validate_local_path(path).map_err(|err| format!("Invalid {label}: {err}"))
}

pub(crate) fn validate_optional_model_path(
    model_path: Option<&str>,
) -> Result<Option<PathBuf>, String> {
    let Some(trimmed) = model_path.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let path = PathBuf::from(trimmed);
    validate_ipc_local_path(&path, "model_path")?;
    Ok(Some(path))
}

pub(crate) fn has_json_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
}

pub(crate) fn canonicalize_with_existing_ancestor(path: &Path) -> PathBuf {
    let mut existing = path.to_path_buf();
    let mut remainder = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            break;
        };
        remainder.push(name.to_os_string());
        if !existing.pop() {
            break;
        }
    }
    let mut resolved = std::fs::canonicalize(&existing).unwrap_or(existing);
    for seg in remainder.into_iter().rev() {
        resolved.push(seg);
    }
    resolved
}

pub(crate) fn validate_profile_export_path(
    paths: &SpeediaPaths,
    dest: &Path,
) -> Result<(), String> {
    validate_ipc_local_path(dest, "export destination")?;
    if dest
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(
            "Profile export destination must not contain parent directory traversal ('..')."
                .to_owned(),
        );
    }
    if !has_json_extension(dest) {
        return Err("Profile export destination must have a .json extension.".to_owned());
    }
    let dest_norm = canonicalize_with_existing_ancestor(dest);
    for internal_dir in [
        &paths.config_dir,
        &paths.cache_dir,
        &paths.logs_dir,
        &paths.engines_dir,
    ] {
        let dir_norm = canonicalize_with_existing_ancestor(internal_dir);
        if dest_norm == dir_norm || dest_norm.starts_with(&dir_norm) {
            return Err(
                "Refusing to export a profile into SpeedIA's internal data directories.".to_owned(),
            );
        }
    }
    Ok(())
}

pub(crate) fn safe_export_file_name(profile_id: &str) -> String {
    let sanitized: String = profile_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let collapsed = sanitized
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let stem = if collapsed.is_empty() {
        "speedia-profile".to_owned()
    } else {
        collapsed.chars().take(64).collect()
    };
    format!("{stem}.json")
}
