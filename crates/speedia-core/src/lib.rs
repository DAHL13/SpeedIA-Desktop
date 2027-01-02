//! Pure, OS- and UI-agnostic core domain types and helpers for SpeedIA.

pub mod bench_report;
pub mod catalog;
pub mod engine_config;
pub mod error;
pub mod gguf;
pub mod hardware;
pub mod heuristics;
pub mod hw_profile;
pub mod models;
pub mod planner;
pub mod profile;
pub mod restore;
pub mod telemetry;
pub mod tuner;

pub use error::CoreError;

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

static QUARANTINE_COUNTER: AtomicU64 = AtomicU64::new(1);
static ATOMIC_WRITE_COUNTER: AtomicU64 = AtomicU64::new(1);

#[cfg(windows)]
fn is_transient_windows_sharing_error(err: &std::io::Error) -> bool {
    matches!(err.raw_os_error(), Some(5 | 32))
}

#[cfg(not(windows))]
fn is_transient_windows_sharing_error(_err: &std::io::Error) -> bool {
    false
}

struct AtomicTempGuard {
    path: PathBuf,
    armed: bool,
}

impl AtomicTempGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for AtomicTempGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn rename_with_windows_retry(src: &Path, dst: &Path) -> std::io::Result<()> {
    let mut last_err = None;
    for attempt in 0..16_u64 {
        match fs::rename(src, dst) {
            Ok(()) => return Ok(()),
            Err(err) if is_transient_windows_sharing_error(&err) && attempt < 15 => {
                last_err = Some(err);
                let delay_ms = ((attempt + 1) * 2).min(20);
                std::thread::sleep(Duration::from_millis(delay_ms));
            }
            Err(err) => return Err(err),
        }
    }
    Err(last_err
        .unwrap_or_else(|| std::io::Error::other(format!("failed to replace '{}'", dst.display()))))
}

/// Returns `true` when a Unix `chmod 0o700` failure is non-fatal (e.g., portable FAT32/exFAT/NTFS-3G
/// filesystems that do not support POSIX ownership/mode bits), matching Windows Decision D9 (H5-11).
pub fn is_nonfatal_unix_chmod_error(kind: std::io::ErrorKind) -> bool {
    matches!(
        kind,
        std::io::ErrorKind::PermissionDenied
            | std::io::ErrorKind::Unsupported
            | std::io::ErrorKind::ReadOnlyFilesystem
    )
}

/// Creates `dir` if missing while refusing symlinks or non-directory targets and attempting
/// `0o700` on Unix. Returns a non-fatal warning string if `chmod 0o700` is unsupported on a
/// portable filesystem (H5-11 / D9).
pub fn ensure_private_dir_with_warning(dir: &Path) -> Result<Option<String>, CoreError> {
    if dir.as_os_str().is_empty() {
        return Ok(None);
    }
    if let Ok(meta) = fs::symlink_metadata(dir) {
        if crate::models::is_symlink_or_junction(&meta) {
            return Err(CoreError::Validation(format!(
                "refusing symlinked SpeedIA data directory '{}'",
                dir.display()
            )));
        }
        if !meta.is_dir() {
            return Err(CoreError::Io(format!(
                "SpeedIA data path '{}' exists and is not a directory",
                dir.display()
            )));
        }
    }
    fs::create_dir_all(dir)?;
    let meta = fs::symlink_metadata(dir)?;
    if crate::models::is_symlink_or_junction(&meta) || !meta.is_dir() {
        return Err(CoreError::Validation(format!(
            "refusing non-directory or symlinked SpeedIA data directory '{}'",
            dir.display()
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(err) = fs::set_permissions(dir, fs::Permissions::from_mode(0o700)) {
            if is_nonfatal_unix_chmod_error(err.kind()) {
                return Ok(Some(format!(
                    "Could not restrict permissions (0700) on '{}': {err}. Continuing on current filesystem.",
                    dir.display()
                )));
            }
            return Err(err.into());
        }
    }
    Ok(None)
}

/// Creates `dir` if missing while refusing symlinks or non-directory targets and setting `0o700` on Unix.
pub fn ensure_private_dir(dir: &Path) -> Result<(), CoreError> {
    let _ = ensure_private_dir_with_warning(dir)?;
    Ok(())
}

/// Atomically writes `bytes` to `path` inside a private SpeedIA directory (enforcing `0o700` on
/// Unix and refusing symlink/junction parent directories), using a process/counter-unique
/// temporary file, `sync_all()`, RAII cleanup on error, and safe replacement retries on Windows.
pub fn write_atomic_unique(path: &Path, bytes: &[u8]) -> Result<(), CoreError> {
    write_atomic_unique_inner(path, bytes, true)
}

/// Atomically writes `bytes` to a user-selected destination path without creating parent
/// directories or modifying parent directory permissions (never runs `chmod 0700` on user folders).
/// Refuses to overwrite an existing symlink destination.
pub fn write_atomic_user_file(path: &Path, bytes: &[u8]) -> Result<(), CoreError> {
    if let Ok(meta) = fs::symlink_metadata(path)
        && crate::models::is_symlink_or_junction(&meta)
    {
        return Err(CoreError::Validation(format!(
            "refusing to overwrite symlink destination '{}'",
            path.display()
        )));
    }
    write_atomic_unique_inner(path, bytes, false)
}

fn write_atomic_unique_inner(
    path: &Path,
    bytes: &[u8],
    secure_parent: bool,
) -> Result<(), CoreError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
        && secure_parent
    {
        ensure_private_dir(parent)?;
    }

    let pid = std::process::id();
    let mut attempt_path = None;
    let mut opened_file = None;
    for _ in 0..8 {
        let seq = ATOMIC_WRITE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let mut os_name = path.as_os_str().to_os_string();
        os_name.push(format!(".{pid}.{seq}.tmp"));
        let candidate = PathBuf::from(os_name);

        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&candidate) {
            Ok(file) => {
                attempt_path = Some(candidate);
                opened_file = Some(file);
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err.into()),
        }
    }

    let (tmp_path, mut file) = match (attempt_path, opened_file) {
        (Some(p), Some(f)) => (p, f),
        _ => {
            return Err(CoreError::Io(format!(
                "failed to allocate unique temp file for '{}'",
                path.display()
            )));
        }
    };
    let mut guard = AtomicTempGuard::new(tmp_path.clone());

    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);

    rename_with_windows_retry(&tmp_path, path)?;
    guard.disarm();
    Ok(())
}

/// Reads a UTF-8 file from disk while enforcing a strict upper bound of `max_bytes`.
pub fn read_bounded_utf8_file(path: &Path, max_bytes: u64) -> Result<String, CoreError> {
    let mut file = None;
    let mut last_err = None;
    for attempt in 0..8_u64 {
        match File::open(path) {
            Ok(f) => {
                file = Some(f);
                break;
            }
            Err(err) if is_transient_windows_sharing_error(&err) && attempt < 7 => {
                last_err = Some(err);
                let delay_ms = ((attempt + 1) * 2).min(10);
                std::thread::sleep(Duration::from_millis(delay_ms));
            }
            Err(err) => return Err(err.into()),
        }
    }
    let file = match file {
        Some(f) => f,
        None => {
            return Err(CoreError::Io(match last_err {
                Some(err) => err.to_string(),
                None => format!("failed to open '{}'", path.display()),
            }));
        }
    };
    let mut buf = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)?;
    if buf.len() as u64 > max_bytes {
        return Err(CoreError::Validation(format!(
            "file '{}' exceeds maximum allowed size of {} bytes",
            path.display(),
            max_bytes
        )));
    }
    String::from_utf8(buf).map_err(|err| {
        CoreError::Validation(format!(
            "file '{}' is not valid UTF-8: {err}",
            path.display()
        ))
    })
}

/// Moves a corrupt state file aside to `<path>.corrupt.<ts>.<pid>.<n>.bak` so evidence
/// is preserved instead of silently overwritten.
pub fn quarantine_corrupt_file(path: &Path) -> Option<PathBuf> {
    if !path.exists() {
        return None;
    }
    let ts = restore::now_unix_ms();
    let seq = QUARANTINE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut os_name = path.as_os_str().to_os_string();
    os_name.push(format!(".corrupt.{ts}.{}.{seq}.bak", std::process::id()));
    let backup = PathBuf::from(os_name);
    rename_with_windows_retry(path, &backup).ok()?;
    Some(backup)
}

/// Preserves an older-schema state file aside as `<path>.v<version>.bak` (or with a unique
/// timestamp/pid/counter suffix if `.v<version>.bak` already exists) so legacy data is never
/// destroyed during invalidation or migration (Decision D18).
pub fn backup_legacy_schema_file(path: &Path, found_version: u32) -> Option<PathBuf> {
    if !path.exists() {
        return None;
    }
    let mut primary_name = path.as_os_str().to_os_string();
    primary_name.push(format!(".v{found_version}.bak"));
    let primary_backup = PathBuf::from(primary_name);
    let backup = if !primary_backup.exists() {
        primary_backup
    } else {
        let ts = restore::now_unix_ms();
        let seq = QUARANTINE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let mut unique_name = path.as_os_str().to_os_string();
        unique_name.push(format!(
            ".v{found_version}.{ts}.{}.{seq}.bak",
            std::process::id()
        ));
        PathBuf::from(unique_name)
    };
    rename_with_windows_retry(path, &backup).ok()?;
    Some(backup)
}

/// Application display name.
pub const APP_NAME: &str = "SpeedIA";

/// Current crate/application version.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Prefix used for all versioned JSON schema identifiers.
pub const SCHEMA_PREFIX: &str = "speedia";

/// Builds a versioned schema identifier in the form `speedia.<kind>.v<version>`.
pub fn schema_id(kind: &str, version: u32) -> String {
    format!("{SCHEMA_PREFIX}.{kind}.v{version}")
}

/// Parses the numeric version from a `speedia.<expected_kind>.v<N>` schema identifier.
pub fn parse_schema_version(actual: &str, expected_kind: &str) -> Option<u32> {
    let prefix = format!("{SCHEMA_PREFIX}.{expected_kind}.v");
    let ver_str = actual.strip_prefix(&prefix)?;
    if ver_str.is_empty() || !ver_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if ver_str.len() > 1 && ver_str.starts_with('0') {
        return None;
    }
    ver_str.parse::<u32>().ok()
}

/// Classification of an on-disk state file's `"schema"` field relative to the version known
/// by this SpeedIA binary (Decision D18).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StateFileSchemaStatus {
    /// File does not exist yet.
    Missing,
    /// File's `"schema"` matches `speedia.<kind>.v<expected_version>`.
    Current,
    /// File is valid JSON with `schema = "speedia.<kind>.v<version>"` where `version < expected_version`.
    Older {
        found_schema: String,
        found_version: u32,
        /// Optional length of a top-level JSON array field (e.g., `"entries"`).
        item_count: Option<usize>,
    },
    /// File is valid JSON with `schema = "speedia.<kind>.v<version>"` where `version > expected_version`.
    Newer {
        found_schema: String,
        found_version: u32,
    },
    /// File cannot be read, exceeds `max_bytes`, is not valid JSON, or lacks a matching `"schema"` kind.
    CorruptOrInvalid,
}

/// Inspects only the top-level `"schema"` field of a persisted JSON state file without
/// requiring the rest of the document to deserialize into the current struct (Decision D18).
pub fn inspect_state_file_schema(
    path: &Path,
    max_bytes: u64,
    expected_kind: &str,
    expected_version: u32,
    count_array_field: Option<&str>,
) -> StateFileSchemaStatus {
    if !path.exists() {
        return StateFileSchemaStatus::Missing;
    }
    if !path.is_file() {
        return StateFileSchemaStatus::CorruptOrInvalid;
    }
    let Ok(raw) = read_bounded_utf8_file(path, max_bytes) else {
        // H5-13: If a future schema version exceeds `max_bytes`, peek a bounded prefix
        // for a top-level `"schema"` field before classifying the file as corrupt.
        if fs::metadata(path)
            .map(|meta| meta.len() > max_bytes)
            .unwrap_or(false)
            && let Some(schema) = read_schema_prefix(path)
            && let Some(found_version) = parse_schema_version(&schema, expected_kind)
            && found_version > expected_version
        {
            return StateFileSchemaStatus::Newer {
                found_schema: schema,
                found_version,
            };
        }
        return StateFileSchemaStatus::CorruptOrInvalid;
    };
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return StateFileSchemaStatus::CorruptOrInvalid;
    };
    let Some(schema) = parsed.get("schema").and_then(serde_json::Value::as_str) else {
        return StateFileSchemaStatus::CorruptOrInvalid;
    };
    let Some(found_version) = parse_schema_version(schema, expected_kind) else {
        return StateFileSchemaStatus::CorruptOrInvalid;
    };
    match found_version.cmp(&expected_version) {
        std::cmp::Ordering::Equal => StateFileSchemaStatus::Current,
        std::cmp::Ordering::Less => {
            let item_count = count_array_field
                .and_then(|field| parsed.get(field))
                .and_then(serde_json::Value::as_array)
                .map(Vec::len);
            StateFileSchemaStatus::Older {
                found_schema: schema.to_owned(),
                found_version,
                item_count,
            }
        }
        std::cmp::Ordering::Greater => StateFileSchemaStatus::Newer {
            found_schema: schema.to_owned(),
            found_version,
        },
    }
}

const SCHEMA_PREFIX_PEEK_BYTES: u64 = 4096;

/// Reads up to `SCHEMA_PREFIX_PEEK_BYTES` from `path` to peek a top-level `"schema"` field
/// from an oversized state file before treating it as corrupt (H5-13 / Decision D18).
fn read_schema_prefix(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut buf = Vec::with_capacity(SCHEMA_PREFIX_PEEK_BYTES as usize);
    file.take(SCHEMA_PREFIX_PEEK_BYTES)
        .read_to_end(&mut buf)
        .ok()?;
    let text = String::from_utf8_lossy(&buf);
    extract_schema_from_prefix(&text)
}

/// Extracts a top-level JSON `"schema"` string value from a bounded file prefix without
/// parsing the full document.
fn extract_schema_from_prefix(prefix: &str) -> Option<String> {
    let bytes = prefix.strip_prefix('\u{feff}').unwrap_or(prefix).as_bytes();
    let mut i = 0usize;
    let skip_ws = |idx: &mut usize| {
        while *idx < bytes.len() && bytes[*idx].is_ascii_whitespace() {
            *idx += 1;
        }
    };
    let parse_simple_string = |idx: &mut usize| -> Option<(String, bool)> {
        if bytes.get(*idx) != Some(&b'"') {
            return None;
        }
        *idx += 1;
        let start = *idx;
        let mut had_escape = false;
        while *idx < bytes.len() {
            let b = bytes[*idx];
            if b == b'\\' {
                had_escape = true;
                *idx = (*idx).checked_add(2)?;
                continue;
            }
            if b == b'"' {
                let slice = bytes.get(start..*idx)?;
                *idx += 1;
                if had_escape {
                    return Some((String::new(), true));
                }
                let s = std::str::from_utf8(slice).ok()?;
                return Some((s.to_owned(), false));
            }
            *idx += 1;
        }
        None
    };

    skip_ws(&mut i);
    if bytes.get(i) != Some(&b'{') {
        return None;
    }
    i += 1;
    let mut depth = 1usize;
    let mut expect_key = true;

    while i < bytes.len() {
        skip_ws(&mut i);
        if i >= bytes.len() {
            return None;
        }
        match bytes[i] {
            b'"' => {
                let (text, escaped) = parse_simple_string(&mut i)?;
                if depth == 1 && expect_key {
                    expect_key = false;
                    skip_ws(&mut i);
                    if bytes.get(i) == Some(&b':') {
                        i += 1;
                        skip_ws(&mut i);
                        if !escaped && text == "schema" {
                            if bytes.get(i) == Some(&b'"') {
                                let (val, val_escaped) = parse_simple_string(&mut i)?;
                                if !val_escaped && !val.is_empty() && val.len() <= 128 {
                                    return Some(val);
                                }
                            }
                            return None;
                        }
                    }
                }
            }
            b',' => {
                if depth == 1 {
                    expect_key = true;
                }
                i += 1;
            }
            b'{' | b'[' => {
                depth = depth.checked_add(1)?;
                i += 1;
            }
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
                i += 1;
                if depth == 0 {
                    return None;
                }
            }
            _ => {
                i += 1;
            }
        }
    }
    None
}

/// Returns `true` if `path` on disk currently contains a state file with a newer schema version
/// than `expected_version` for `expected_kind` (Decision D18).
pub fn is_newer_schema_file(
    path: &Path,
    max_bytes: u64,
    expected_kind: &str,
    expected_version: u32,
) -> bool {
    matches!(
        inspect_state_file_schema(path, max_bytes, expected_kind, expected_version, None),
        StateFileSchemaStatus::Newer { .. }
    )
}

/// Ensures `path` on disk does not contain a newer-schema state file before overwriting or
/// deleting it (Decision D18). Returns [`CoreError::NewerSchema`] if a newer schema is present.
pub fn ensure_writable_schema(
    path: &Path,
    max_bytes: u64,
    expected_kind: &str,
    expected_version: u32,
) -> Result<(), CoreError> {
    if let StateFileSchemaStatus::Newer { found_schema, .. } =
        inspect_state_file_schema(path, max_bytes, expected_kind, expected_version, None)
    {
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("state file")
            .to_owned();
        return Err(CoreError::NewerSchema {
            file_name,
            expected: schema_id(expected_kind, expected_version),
            found: found_schema,
        });
    }
    Ok(())
}

/// Formats a consistent, non-destructive warning message when a state file was created by
/// a newer version of SpeedIA (Decision D18).
pub fn format_newer_schema_notice(
    file_name: &str,
    found_schema: &str,
    expected_schema: &str,
) -> String {
    format!(
        "{file_name} was created by a newer version of SpeedIA (schema '{found_schema}', expected '{expected_schema}'); leaving the file untouched and using in-memory defaults for this session without writing to disk."
    )
}

/// Validates that an incoming schema string matches the expected schema identifier.
pub fn validate_schema(actual: &str, expected: &str) -> Result<(), CoreError> {
    if actual == expected {
        Ok(())
    } else {
        Err(CoreError::InvalidSchema {
            expected: expected.to_owned(),
            found: actual.to_owned(),
        })
    }
}

/// Returns `true` for Unicode Bidirectional (BiDi) formatting control characters (`Cf`).
pub fn is_bidi_control(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

/// Returns `true` if `text` contains any control character or Unicode BiDi override/isolate.
pub fn has_control_or_bidi(text: &str) -> bool {
    text.chars().any(|c| c.is_control() || is_bidi_control(c))
}

/// Strips ANSI CSI/OSC/2-byte escape sequences, control characters, and Unicode BiDi overrides.
pub fn strip_unsafe_display_chars(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.peek().copied() {
                // CSI sequence: ESC [ <params> <final byte 0x40..=0x7E>
                Some('[') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if ('@'..='~').contains(&next) {
                            break;
                        }
                    }
                }
                // OSC sequence: ESC ] ... (BEL or ST)
                Some(']') => {
                    chars.next();
                    while let Some(next) = chars.next() {
                        if next == '\x07' {
                            break;
                        }
                        if next == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                // 2-byte ESC sequence
                Some(next) if ('@'..='_').contains(&next) => {
                    chars.next();
                }
                _ => {}
            }
            continue;
        }
        if c.is_control() || is_bidi_control(c) {
            continue;
        }
        out.push(c);
    }
    out
}

/// High-level optimization goal chosen by the user in Simple Mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OptimizationGoal {
    /// Prioritize maximum token generation throughput.
    Fast,
    /// Prioritize maximum context window size within memory limits.
    LongContext,
    /// Minimize memory footprint and power usage.
    Lightweight,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_id_formats_expected_identifier() {
        assert_eq!(schema_id("profile", 1), "speedia.profile.v1");
        assert_eq!(schema_id("hardware", 2), "speedia.hardware.v2");
    }

    #[test]
    fn validate_schema_accepts_match_and_rejects_mismatch() {
        assert_eq!(
            validate_schema("speedia.profile.v1", "speedia.profile.v1"),
            Ok(())
        );
        assert_eq!(
            validate_schema("speedia.profile.v0", "speedia.profile.v1"),
            Err(CoreError::InvalidSchema {
                expected: "speedia.profile.v1".to_owned(),
                found: "speedia.profile.v0".to_owned(),
            })
        );
    }

    #[test]
    fn optimization_goal_json_round_trip() {
        let goals = [
            OptimizationGoal::Fast,
            OptimizationGoal::LongContext,
            OptimizationGoal::Lightweight,
        ];
        for goal in goals {
            let serialized = serde_json::to_string(&goal).expect("serialize goal");
            let deserialized: OptimizationGoal =
                serde_json::from_str(&serialized).expect("deserialize goal");
            assert_eq!(deserialized, goal);
        }
        assert_eq!(
            serde_json::to_string(&OptimizationGoal::LongContext).expect("serialize"),
            "\"long_context\""
        );
    }

    #[cfg(windows)]
    #[test]
    fn quarantine_corrupt_file_retries_transient_sharing_violation() {
        use std::os::windows::fs::OpenOptionsExt;

        let dir =
            std::env::temp_dir().join(format!("speedia_quarantine_retry_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create dir");
        let target = dir.join("engine.json");
        fs::write(&target, b"{ corrupt").expect("write corrupt");

        // Open with share_mode(0) (no FILE_SHARE_DELETE) so fs::rename hits ERROR_SHARING_VIOLATION (32).
        let held = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&target)
            .expect("open file with share_mode(0)");
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(40));
            drop(held);
        });

        let backup = quarantine_corrupt_file(&target);
        releaser.join().expect("join releaser");
        let backup = backup.expect("quarantine_corrupt_file must retry Windows sharing error 32");
        assert!(backup.is_file());
        assert!(!target.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_private_dir_and_atomic_write_refuse_file_parents_and_apply_private_permissions() {
        let root =
            std::env::temp_dir().join(format!("speedia_v11_private_dir_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("create root");

        let blocker = root.join("not_a_dir");
        fs::write(&blocker, b"file").expect("write blocker");
        assert!(ensure_private_dir(&blocker).is_err());
        assert!(write_atomic_unique(&blocker.join("state.json"), b"{}").is_err());

        let private_dir = root.join("nested").join("config");
        let target = private_dir.join("profiles.json");
        write_atomic_unique(&target, b"{\"ok\":true}").expect("write in new private dir");
        assert!(private_dir.is_dir());
        assert!(target.is_file());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = fs::metadata(&private_dir)
                .expect("dir meta")
                .permissions()
                .mode()
                & 0o777;
            let file_mode = fs::metadata(&target)
                .expect("file meta")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700);
            assert_eq!(file_mode, 0o600);
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn nonfatal_unix_chmod_error_matches_portable_filesystem_errors() {
        assert!(is_nonfatal_unix_chmod_error(
            std::io::ErrorKind::PermissionDenied
        ));
        assert!(is_nonfatal_unix_chmod_error(
            std::io::ErrorKind::Unsupported
        ));
        assert!(is_nonfatal_unix_chmod_error(
            std::io::ErrorKind::ReadOnlyFilesystem
        ));
        assert!(!is_nonfatal_unix_chmod_error(std::io::ErrorKind::NotFound));
        assert!(!is_nonfatal_unix_chmod_error(std::io::ErrorKind::Other));

        let dir =
            std::env::temp_dir().join(format!("speedia_ensure_priv_warn_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let res = ensure_private_dir_with_warning(&dir).expect("ensure private dir");
        assert!(dir.is_dir());
        assert!(res.is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inspect_state_file_schema_peeks_bounded_prefix_for_oversized_newer_files() {
        let dir = std::env::temp_dir().join(format!(
            "speedia_h5_13_schema_prefix_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create dir");

        let newer_path = dir.join("newer_oversized.json");
        let mut newer_content = String::from("{\"schema\":\"speedia.restore.v2\",\"entries\":\"");
        newer_content.push_str(&"x".repeat(8192));
        newer_content.push_str("\"}");
        fs::write(&newer_path, newer_content.as_bytes()).expect("write newer oversized");
        assert_eq!(
            inspect_state_file_schema(&newer_path, 1024, "restore", 1, Some("entries")),
            StateFileSchemaStatus::Newer {
                found_schema: "speedia.restore.v2".to_owned(),
                found_version: 2,
            }
        );

        let nested_newer = dir.join("nested_only.json");
        let mut nested_content =
            String::from("{\"meta\":{\"schema\":\"speedia.restore.v2\"},\"pad\":\"");
        nested_content.push_str(&"y".repeat(4096));
        nested_content.push_str("\"}");
        fs::write(&nested_newer, nested_content.as_bytes()).expect("write nested");
        assert_eq!(
            inspect_state_file_schema(&nested_newer, 1024, "restore", 1, Some("entries")),
            StateFileSchemaStatus::CorruptOrInvalid
        );

        let corrupt_oversized = dir.join("corrupt_oversized.json");
        let corrupt_content = "z".repeat(4096);
        fs::write(&corrupt_oversized, corrupt_content.as_bytes()).expect("write corrupt");
        assert_eq!(
            inspect_state_file_schema(&corrupt_oversized, 1024, "restore", 1, Some("entries")),
            StateFileSchemaStatus::CorruptOrInvalid
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_atomic_user_file_writes_in_existing_dir_without_error() {
        let dir =
            std::env::temp_dir().join(format!("speedia_user_export_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        let dest = dir.join("profile.json");
        write_atomic_user_file(&dest, br#"{"ok":true}"#).expect("write user file");
        assert_eq!(fs::read_to_string(&dest).expect("read"), r#"{"ok":true}"#);
        let _ = fs::remove_dir_all(&dir);
    }
}
