use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{SystemTime, UNIX_EPOCH};

use speedia_core::{
    CoreError, ensure_writable_schema, read_bounded_utf8_file, validate_schema, write_atomic_unique,
};

use crate::EngineError;
use crate::paths::SpeediaPaths;

use super::catalog::{validate_asset_name, validate_release_tag};
use super::extract::extract_archive_safe;
use super::types::{
    DirCleanupGuard, FileCleanupGuard, InstalledEngineEntry, InstalledEngineManifest,
    ReleaseAssetOption,
};
use super::verify::{
    download_verified_file, ensure_llama_release_download_url, parse_sha256_digest,
};
use super::{
    INSTALLED_ENGINES_SCHEMA_V1, MAX_DOWNLOAD_BYTES, MAX_INSTALLED_MANIFEST_BYTES,
    TEMP_FILE_COUNTER,
};

/// Loads the SpeedIA-managed installed-engines manifest with size bounds, returning empty if absent.
pub fn load_installed_manifest(
    paths: &SpeediaPaths,
) -> Result<InstalledEngineManifest, EngineError> {
    let path = paths.installed_manifest_path();
    if !path.is_file() {
        return Ok(InstalledEngineManifest::default());
    }
    let content = read_bounded_utf8_file(&path, MAX_INSTALLED_MANIFEST_BYTES).map_err(|err| {
        EngineError::Runtime(format!(
            "failed to read installed engines manifest '{}': {err}",
            path.display()
        ))
    })?;
    let manifest: InstalledEngineManifest = serde_json::from_str(&content).map_err(|err| {
        EngineError::Runtime(format!(
            "failed to parse installed engines manifest '{}': {err}",
            path.display()
        ))
    })?;
    validate_schema(&manifest.schema, INSTALLED_ENGINES_SCHEMA_V1)
        .map_err(|err| EngineError::Runtime(err.to_string()))?;
    Ok(manifest)
}

/// Saves the SpeedIA-managed installed-engines manifest atomically via unique temp file, `sync_all`, and `rename`.
/// Refuses to overwrite newer-schema files (D18).
pub fn save_installed_manifest(
    paths: &SpeediaPaths,
    manifest: &InstalledEngineManifest,
) -> Result<(), EngineError> {
    paths.ensure_dirs()?;
    let path = paths.installed_manifest_path();
    if let Err(err) =
        ensure_writable_schema(&path, MAX_INSTALLED_MANIFEST_BYTES, "installed_engines", 1)
    {
        return Err(match err {
            CoreError::NewerSchema {
                file_name,
                expected,
                found,
            } => EngineError::NewerSchema {
                file_name,
                expected,
                found,
            },
            other => EngineError::Runtime(other.to_string()),
        });
    }
    let json = serde_json::to_string_pretty(manifest)
        .map_err(|err| EngineError::Runtime(format!("failed to serialize manifest: {err}")))?;
    write_atomic_unique(&path, json.as_bytes()).map_err(|err| {
        EngineError::Runtime(format!(
            "failed to replace installed engines manifest '{}': {err}",
            path.display()
        ))
    })
}

/// Marks a previously downloaded managed engine entry as accepted by the user.
pub fn accept_installed_engine(
    paths: &SpeediaPaths,
    entry_id: &str,
) -> Result<InstalledEngineEntry, EngineError> {
    let mut manifest = load_installed_manifest(paths)?;
    let entry = manifest
        .entries
        .iter_mut()
        .find(|e| e.id == entry_id)
        .ok_or_else(|| EngineError::NotFound {
            engine: entry_id.to_owned(),
        })?;
    entry.accepted_by_user = true;
    let updated = entry.clone();
    save_installed_manifest(paths, &manifest)?;
    Ok(updated)
}

/// Downloads, verifies (official GitHub HTTPS, non-zero size, required SHA-256), and extracts
/// a selected `llama.cpp` release asset.
///
/// Always persists `accepted_by_user: false` (explicit acceptance is required in a separate step).
/// If the asset has a companion runtime bundle (e.g. `cudart-*`), it is also downloaded, verified,
/// and extracted into the same installation directory.
pub fn download_and_install_asset(
    paths: &SpeediaPaths,
    option: &ReleaseAssetOption,
) -> Result<InstalledEngineEntry, EngineError> {
    validate_release_tag(&option.tag)?;
    validate_asset_name(&option.asset_name)?;
    ensure_llama_release_download_url(&option.download_url)?;
    if option.size_bytes == 0 || option.size_bytes > MAX_DOWNLOAD_BYTES {
        return Err(EngineError::VerificationFailed(format!(
            "refusing release asset with out-of-range size {} bytes (allowed 1..={MAX_DOWNLOAD_BYTES})",
            option.size_bytes
        )));
    }
    let expected_sha256 = option
        .sha256
        .as_deref()
        .and_then(|s| parse_sha256_digest(Some(s)))
        .ok_or_else(|| {
            EngineError::VerificationFailed(format!(
                "refusing release asset '{}' without a valid SHA-256 digest",
                option.asset_name
            ))
        })?;

    let companion_expected_sha256 = if let Some(companion) = &option.companion_asset {
        validate_asset_name(&companion.asset_name)?;
        ensure_llama_release_download_url(&companion.download_url)?;
        if companion.size_bytes == 0 || companion.size_bytes > MAX_DOWNLOAD_BYTES {
            return Err(EngineError::VerificationFailed(format!(
                "refusing companion asset with out-of-range size {} bytes (allowed 1..={MAX_DOWNLOAD_BYTES})",
                companion.size_bytes
            )));
        }
        let sha = companion
            .sha256
            .as_deref()
            .and_then(|s| parse_sha256_digest(Some(s)))
            .ok_or_else(|| {
                EngineError::VerificationFailed(format!(
                    "refusing companion asset '{}' without a valid SHA-256 digest",
                    companion.asset_name
                ))
            })?;
        Some(sha)
    } else {
        None
    };

    paths.ensure_dirs()?;

    let safe_dir_name = sanitize_id(&format!("{}-{}", option.tag, option.backend_detail));
    let install_dir = paths.engines_dir.join("llama.cpp").join(&safe_dir_name);

    // Stage into a unique temp directory first, cleaned up automatically on any error.
    let nonce = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let staging_dir = paths.cache_dir.join(format!(
        "extract_{safe_dir_name}_{}_{}_{}",
        std::process::id(),
        now_unix_secs(),
        nonce
    ));
    std::fs::create_dir(&staging_dir).map_err(|err| {
        EngineError::Runtime(format!(
            "failed to create staging dir '{}': {err}",
            staging_dir.display()
        ))
    })?;
    let mut staging_guard = DirCleanupGuard::new(staging_dir.clone());

    let entry_id = format!("managed:{safe_dir_name}");
    // Validate manifest writability and revoke any prior acceptance BEFORE promoting new binaries
    // so an interrupted install can never leave unaccepted files marked accepted_by_user: true.
    let mut pre_manifest = load_installed_manifest(paths)?;
    let had_existing = pre_manifest.entries.iter().any(|e| e.id == entry_id);
    if had_existing {
        for existing in &mut pre_manifest.entries {
            if existing.id == entry_id {
                existing.accepted_by_user = false;
            }
        }
        save_installed_manifest(paths, &pre_manifest)?;
    }

    let archive_nonce = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let archive_path = paths.cache_dir.join(format!(
        "dl_{}_{}_{}_{}",
        std::process::id(),
        now_unix_secs(),
        archive_nonce,
        option.asset_name
    ));
    let _archive_guard = FileCleanupGuard::new(archive_path.clone());
    let sha256 = download_verified_file(
        &option.download_url,
        &archive_path,
        option.size_bytes,
        Some(&expected_sha256),
    )?;
    extract_archive_safe(&archive_path, &staging_dir)?;

    let mut companion_record: Option<(String, String)> = None;
    if let (Some(companion), Some(comp_sha)) = (
        &option.companion_asset,
        companion_expected_sha256.as_deref(),
    ) {
        let comp_nonce = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let comp_path = paths.cache_dir.join(format!(
            "dl_{}_{}_{}_{}",
            std::process::id(),
            now_unix_secs(),
            comp_nonce,
            companion.asset_name
        ));
        let _comp_guard = FileCleanupGuard::new(comp_path.clone());
        let comp_actual_sha = download_verified_file(
            &companion.download_url,
            &comp_path,
            companion.size_bytes,
            Some(comp_sha),
        )?;
        extract_archive_safe(&comp_path, &staging_dir)?;
        companion_record = Some((companion.asset_name.clone(), comp_actual_sha));
    }

    let server_name = crate::discovery::server_exe_name();
    let binary_path =
        promote_staged_install(&staging_dir, &install_dir, server_name, &option.asset_name)?;
    staging_guard.disarm();

    let (companion_asset_name, companion_sha256) = match companion_record {
        Some((name, sha)) => (Some(name), Some(sha)),
        None => (None, None),
    };

    let entry = InstalledEngineEntry {
        id: entry_id,
        tag: option.tag.clone(),
        backend: option.backend,
        backend_detail: option.backend_detail.clone(),
        asset_name: option.asset_name.clone(),
        install_dir,
        binary_path,
        sha256,
        sha256_verified: true,
        companion_asset_name,
        companion_sha256,
        size_bytes: option.size_bytes,
        accepted_by_user: false,
        installed_at_unix: now_unix_secs(),
    };

    let mut manifest = load_installed_manifest(paths)?;
    manifest.entries.retain(|e| e.id != entry.id);
    manifest.entries.push(entry.clone());
    save_installed_manifest(paths, &manifest)?;

    Ok(entry)
}

/// Verifies that `staging_dir` contains `server_name` BEFORE replacing `install_dir`,
/// swapping via a temporary backup directory so any failure preserves the previous installation.
pub(super) fn promote_staged_install(
    staging_dir: &Path,
    install_dir: &Path,
    server_name: &str,
    asset_name: &str,
) -> Result<PathBuf, EngineError> {
    promote_staged_install_with_mover(
        staging_dir,
        install_dir,
        server_name,
        asset_name,
        &mut move_dir_with_fallback,
    )
}

pub(super) fn promote_staged_install_with_mover<F>(
    staging_dir: &Path,
    install_dir: &Path,
    server_name: &str,
    asset_name: &str,
    move_dir: &mut F,
) -> Result<PathBuf, EngineError>
where
    F: FnMut(&Path, &Path) -> Result<(), EngineError>,
{
    let staged_binary = find_file_recursive(staging_dir, server_name).ok_or_else(|| {
        EngineError::VerificationFailed(format!(
            "archive '{asset_name}' did not contain '{server_name}'"
        ))
    })?;
    let rel_binary = staged_binary
        .strip_prefix(staging_dir)
        .map(Path::to_path_buf)
        .map_err(|_| {
            EngineError::VerificationFailed(format!(
                "failed to resolve relative binary path inside archive '{asset_name}'"
            ))
        })?;

    if let Some(parent) = install_dir.parent() {
        std::fs::create_dir_all(parent).map_err(|err| {
            EngineError::Runtime(format!(
                "failed to create engines parent dir '{}': {err}",
                parent.display()
            ))
        })?;
    }

    let backup_dir = if install_dir.exists() {
        let nonce = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let mut bak_os = install_dir.as_os_str().to_os_string();
        bak_os.push(format!(".{}.{}.old", std::process::id(), nonce));
        let bak_path = PathBuf::from(bak_os);
        move_dir(install_dir, &bak_path)?;
        Some(bak_path)
    } else {
        None
    };

    let rollback = |move_dir: &mut F| {
        let _ = std::fs::remove_dir_all(install_dir);
        if let Some(bak) = &backup_dir {
            let _ = move_dir(bak, install_dir);
        }
    };

    if let Err(err) = move_dir(staging_dir, install_dir) {
        rollback(move_dir);
        return Err(err);
    }

    let final_binary = install_dir.join(rel_binary);
    if !final_binary.is_file() {
        rollback(move_dir);
        return Err(EngineError::VerificationFailed(format!(
            "promoted archive '{asset_name}' missing expected '{server_name}'"
        )));
    }

    if let Some(bak) = backup_dir {
        let _ = std::fs::remove_dir_all(bak);
    }

    Ok(final_binary)
}

pub(super) fn move_dir_with_fallback(src: &Path, dst: &Path) -> Result<(), EngineError> {
    if std::fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    copy_dir_recursive(src, dst)?;
    std::fs::remove_dir_all(src).map_err(|err| {
        EngineError::Runtime(format!(
            "failed to remove staging directory '{}': {err}",
            src.display()
        ))
    })?;
    Ok(())
}

pub(super) fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), EngineError> {
    std::fs::create_dir_all(dst).map_err(|err| {
        EngineError::Runtime(format!("failed to create dir '{}': {err}", dst.display()))
    })?;
    for entry in std::fs::read_dir(src).map_err(|err| {
        EngineError::Runtime(format!("failed to read dir '{}': {err}", src.display()))
    })? {
        let entry = entry.map_err(|err| EngineError::Runtime(err.to_string()))?;
        let file_type = entry
            .file_type()
            .map_err(|err| EngineError::Runtime(err.to_string()))?;
        let target = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_recursive(&entry.path(), &target)?;
        } else if file_type.is_file() {
            std::fs::copy(entry.path(), &target).map_err(|err| {
                EngineError::Runtime(format!(
                    "failed to copy '{}' to '{}': {err}",
                    entry.path().display(),
                    target.display()
                ))
            })?;
        } else if file_type.is_symlink() {
            #[cfg(unix)]
            {
                let link_target = std::fs::read_link(entry.path()).map_err(|err| {
                    EngineError::Runtime(format!(
                        "failed to read symlink '{}': {err}",
                        entry.path().display()
                    ))
                })?;
                std::os::unix::fs::symlink(&link_target, &target).map_err(|err| {
                    EngineError::Runtime(format!(
                        "failed to copy symlink '{}': {err}",
                        target.display()
                    ))
                })?;
            }
        }
    }
    Ok(())
}

pub(super) fn find_file_recursive(root: &Path, file_name: &str) -> Option<PathBuf> {
    let mut stack = vec![root.to_path_buf()];
    let mut visited = BTreeSet::new();
    while let Some(dir) = stack.pop() {
        if !visited.insert(dir.clone()) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let path = entry.path();
            if ft.is_file()
                && path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case(file_name))
            {
                return Some(path);
            } else if ft.is_dir() {
                stack.push(path);
            }
        }
    }
    None
}

pub(super) fn sanitize_id(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

pub(super) fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
