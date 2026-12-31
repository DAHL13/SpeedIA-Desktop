use std::fs::File;
use std::io::{BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};

use flate2::read::GzDecoder;
use tar::Archive;
use zip::ZipArchive;

use crate::EngineError;

use super::types::ExtractLimits;

/// Safely extracts a `.zip`, `.tar.gz`, or `.tgz` archive into `dest_dir`, rejecting path traversal
/// and enforcing [`ExtractLimits::default()`].
pub fn extract_archive_safe(archive_path: &Path, dest_dir: &Path) -> Result<(), EngineError> {
    extract_archive_safe_with_limits(archive_path, dest_dir, ExtractLimits::default())
}

/// Safely extracts a `.zip`, `.tar.gz`, or `.tgz` archive into `dest_dir` with explicit resource bounds.
pub fn extract_archive_safe_with_limits(
    archive_path: &Path,
    dest_dir: &Path,
    limits: ExtractLimits,
) -> Result<(), EngineError> {
    let lower = archive_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();

    if lower.ends_with(".zip") {
        extract_zip_safe_with_limits(archive_path, dest_dir, limits)
    } else if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        extract_tar_gz_safe_with_limits(archive_path, dest_dir, limits)
    } else {
        Err(EngineError::VerificationFailed(format!(
            "unsupported archive format '{}'",
            archive_path.display()
        )))
    }
}

pub(super) fn is_windows_reserved_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

pub(super) fn validate_relative_archive_path(rel: &Path) -> Result<PathBuf, EngineError> {
    let mut clean = PathBuf::new();
    for component in rel.components() {
        match component {
            Component::Normal(part) => {
                let s = part.to_string_lossy();
                if s.contains(':')
                    || s.chars().any(char::is_control)
                    || s.ends_with('.')
                    || s.ends_with(' ')
                    || is_windows_reserved_device_name(&s)
                {
                    return Err(EngineError::VerificationFailed(format!(
                        "unsafe archive entry path '{}'",
                        rel.display()
                    )));
                }
                clean.push(part);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(EngineError::VerificationFailed(format!(
                    "unsafe archive entry path '{}'",
                    rel.display()
                )));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(EngineError::VerificationFailed(
            "empty archive entry path".to_owned(),
        ));
    }
    Ok(clean)
}

pub(super) fn copy_bounded<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    max_file_bytes: u64,
    remaining_total: u64,
    entry_display: &Path,
) -> Result<u64, EngineError> {
    let cap = max_file_bytes.min(remaining_total);
    let mut limited = reader.take(cap.saturating_add(1));
    let written = std::io::copy(&mut limited, writer).map_err(|err| {
        EngineError::Runtime(format!(
            "failed to extract '{}': {err}",
            entry_display.display()
        ))
    })?;
    if written > max_file_bytes {
        return Err(EngineError::VerificationFailed(format!(
            "archive entry '{}' exceeds max file size ({max_file_bytes} bytes)",
            entry_display.display()
        )));
    }
    if written > remaining_total {
        return Err(EngineError::VerificationFailed(format!(
            "archive exceeds total decompressed size limit while extracting '{}'",
            entry_display.display()
        )));
    }
    Ok(written)
}

pub(super) fn validate_relative_symlink_target(
    entry_rel: &Path,
    link_target: &Path,
) -> Result<PathBuf, EngineError> {
    let raw = link_target.to_string_lossy();
    if raw.is_empty()
        || raw.starts_with('/')
        || raw.starts_with('\\')
        || raw.chars().any(char::is_control)
        || link_target.is_absolute()
    {
        return Err(EngineError::VerificationFailed(format!(
            "unsafe symlink target '{}' in archive",
            link_target.display()
        )));
    }
    let mut clean = PathBuf::new();
    for component in link_target.components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(EngineError::VerificationFailed(format!(
                    "unsafe symlink target '{}' in archive",
                    link_target.display()
                )));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(EngineError::VerificationFailed(
            "empty symlink target in archive".to_owned(),
        ));
    }
    // Verify the resolved target remains within the archive root (no escape via parent traversal).
    let mut resolved_depth: usize = entry_rel
        .parent()
        .map(|p| p.components().count())
        .unwrap_or(0);
    for component in clean.components() {
        if let Component::Normal(_) = component {
            resolved_depth = resolved_depth.saturating_add(1);
        }
    }
    if resolved_depth == 0 {
        return Err(EngineError::VerificationFailed(format!(
            "unsafe symlink target '{}' in archive",
            link_target.display()
        )));
    }
    Ok(clean)
}

pub(super) fn extract_zip_safe_with_limits(
    archive_path: &Path,
    dest_dir: &Path,
    limits: ExtractLimits,
) -> Result<(), EngineError> {
    let file = File::open(archive_path).map_err(|err| {
        EngineError::Runtime(format!(
            "failed to open zip '{}': {err}",
            archive_path.display()
        ))
    })?;
    let mut archive = ZipArchive::new(BufReader::new(file)).map_err(|err| {
        EngineError::VerificationFailed(format!(
            "invalid zip archive '{}': {err}",
            archive_path.display()
        ))
    })?;

    if archive.len() > limits.max_entries {
        return Err(EngineError::VerificationFailed(format!(
            "zip archive contains {} entries, exceeding limit of {}",
            archive.len(),
            limits.max_entries
        )));
    }

    let mut total_extracted: u64 = 0;

    for idx in 0..archive.len() {
        let mut entry = archive.by_index(idx).map_err(|err| {
            EngineError::VerificationFailed(format!("corrupt zip entry #{idx}: {err}"))
        })?;
        if entry.is_symlink() {
            return Err(EngineError::VerificationFailed(format!(
                "symlinks are not permitted in zip archives (entry #{idx})"
            )));
        }
        let Some(enclosed) = entry.enclosed_name() else {
            return Err(EngineError::VerificationFailed(format!(
                "unsafe zip entry path '{}'",
                entry
                    .name()
                    .map(|n| n.into_owned())
                    .unwrap_or_else(|_| "<invalid>".to_owned())
            )));
        };
        let rel = validate_relative_archive_path(&enclosed)?;
        let out_path = dest_dir.join(rel);

        if entry.is_dir() {
            std::fs::create_dir_all(&out_path).map_err(|err| {
                EngineError::Runtime(format!(
                    "failed to create dir '{}': {err}",
                    out_path.display()
                ))
            })?;
        } else {
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent).map_err(|err| {
                    EngineError::Runtime(format!(
                        "failed to create parent dir '{}': {err}",
                        parent.display()
                    ))
                })?;
            }
            let remaining = limits.max_total_bytes.saturating_sub(total_extracted);
            let mut out_file = File::create(&out_path).map_err(|err| {
                EngineError::Runtime(format!(
                    "failed to create extracted file '{}': {err}",
                    out_path.display()
                ))
            })?;
            let written = copy_bounded(
                &mut entry,
                &mut out_file,
                limits.max_file_bytes,
                remaining,
                &out_path,
            )?;
            total_extracted = total_extracted.saturating_add(written);
            apply_unix_permissions(&out_path, entry.unix_mode());
        }
    }

    Ok(())
}

pub(super) fn extract_tar_gz_safe_with_limits(
    archive_path: &Path,
    dest_dir: &Path,
    limits: ExtractLimits,
) -> Result<(), EngineError> {
    let file = File::open(archive_path).map_err(|err| {
        EngineError::Runtime(format!(
            "failed to open tar.gz '{}': {err}",
            archive_path.display()
        ))
    })?;
    const TAR_HEADER_ALLOWANCE_BYTES: u64 = 64 * 1024 * 1024;
    let decoder = GzDecoder::new(BufReader::new(file)).take(
        limits
            .max_total_bytes
            .saturating_add(TAR_HEADER_ALLOWANCE_BYTES),
    );
    let mut archive = Archive::new(decoder);

    let entries = archive.entries().map_err(|err| {
        EngineError::VerificationFailed(format!(
            "invalid tar.gz archive '{}': {err}",
            archive_path.display()
        ))
    })?;

    let mut entry_count: usize = 0;
    let mut total_extracted: u64 = 0;

    for item in entries {
        entry_count = entry_count.saturating_add(1);
        if entry_count > limits.max_entries {
            return Err(EngineError::VerificationFailed(format!(
                "tar.gz archive exceeds max entry count ({})",
                limits.max_entries
            )));
        }

        let mut entry = item.map_err(|err| {
            EngineError::VerificationFailed(format!("corrupt tar.gz entry: {err}"))
        })?;
        let raw_path = entry.path().map_err(|err| {
            EngineError::VerificationFailed(format!("invalid tar entry path: {err}"))
        })?;
        let rel = validate_relative_archive_path(&raw_path)?;
        let out_path = dest_dir.join(&rel);

        let entry_type = entry.header().entry_type();
        if !entry_type.is_file() && entry.header().size().unwrap_or(0) > 0 {
            return Err(EngineError::VerificationFailed(format!(
                "non-file tar entry '{}' declares unexpected payload size",
                rel.display()
            )));
        }
        if entry_type.is_hard_link() {
            return Err(EngineError::VerificationFailed(format!(
                "hard links are not allowed in archive ('{}')",
                rel.display()
            )));
        }
        if entry_type.is_symlink() {
            let link_target = entry
                .link_name()
                .map_err(|err| {
                    EngineError::VerificationFailed(format!("invalid symlink target: {err}"))
                })?
                .ok_or_else(|| {
                    EngineError::VerificationFailed(format!(
                        "symlink entry '{}' missing link target",
                        rel.display()
                    ))
                })?;
            let clean_target = validate_relative_symlink_target(&rel, &link_target)?;
            #[cfg(unix)]
            {
                if let Some(parent) = out_path.parent() {
                    std::fs::create_dir_all(parent).map_err(|err| {
                        EngineError::Runtime(format!(
                            "failed to create parent dir '{}': {err}",
                            parent.display()
                        ))
                    })?;
                }
                if out_path.symlink_metadata().is_ok() {
                    let _ = std::fs::remove_file(&out_path);
                }
                std::os::unix::fs::symlink(&clean_target, &out_path).map_err(|err| {
                    EngineError::Runtime(format!(
                        "failed to create symlink '{}' -> '{}': {err}",
                        out_path.display(),
                        clean_target.display()
                    ))
                })?;
            }
            #[cfg(not(unix))]
            let _ = clean_target;
            continue;
        }

        if entry_type.is_dir() {
            std::fs::create_dir_all(&out_path).map_err(|err| {
                EngineError::Runtime(format!(
                    "failed to create dir '{}': {err}",
                    out_path.display()
                ))
            })?;
        } else if entry_type.is_file() {
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent).map_err(|err| {
                    EngineError::Runtime(format!(
                        "failed to create parent dir '{}': {err}",
                        parent.display()
                    ))
                })?;
            }
            let remaining = limits.max_total_bytes.saturating_sub(total_extracted);
            let mut out_file = File::create(&out_path).map_err(|err| {
                EngineError::Runtime(format!(
                    "failed to create extracted file '{}': {err}",
                    out_path.display()
                ))
            })?;
            let written = copy_bounded(
                &mut entry,
                &mut out_file,
                limits.max_file_bytes,
                remaining,
                &out_path,
            )?;
            total_extracted = total_extracted.saturating_add(written);
            apply_unix_permissions(&out_path, entry.header().mode().ok());
        } else {
            return Err(EngineError::VerificationFailed(format!(
                "unsupported special archive entry type {:?} for '{}'",
                entry_type,
                rel.display()
            )));
        }
    }

    Ok(())
}

/// Masks Unix file permissions to owner-only (`0o700` executable / `0o600` regular),
/// stripping SUID (`0o4000`), SGID (`0o2000`), sticky (`0o1000`), and group/other bits (`0o077`).
#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn sanitize_unix_mode(mode: u32) -> u32 {
    if (mode & 0o100) != 0 { 0o700 } else { 0o600 }
}

#[cfg(unix)]
pub(super) fn apply_unix_permissions(path: &Path, mode: Option<u32>) {
    use std::os::unix::fs::PermissionsExt;
    if let Some(m) = mode {
        let safe_mode = sanitize_unix_mode(m);
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(safe_mode));
    }
}

#[cfg(not(unix))]
pub(super) fn apply_unix_permissions(_path: &Path, _mode: Option<u32>) {}
