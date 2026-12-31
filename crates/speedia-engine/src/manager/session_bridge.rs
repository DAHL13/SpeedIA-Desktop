//! Opt-in ephemeral local session bridge (`speedia.engine_session.v1`) for same-user SpeedIA Router.
//!
//! When explicitly enabled (`allow_local_router_bridge = true`), writes an owner-only,
//! strictly loopback JSON session descriptor to `<config_dir>/engine_session.json` while an
//! engine process managed by Desktop is active, and deletes it immediately on stop, crash,
//! idle unload, bridge revocation, or Desktop exit.

use std::fmt;
use std::fs;
use std::path::Path;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use speedia_core::models::is_symlink_or_junction;
use speedia_core::restore::now_unix_ms;
use speedia_core::{CoreError, ensure_writable_schema, validate_schema, write_atomic_unique};

use crate::EngineError;
use crate::logs::{EngineLogStore, LogStream};
use crate::paths::{SpeediaPaths, ensure_dir_secure, restrict_file_permissions};
use crate::telemetry::is_engine_status_active;
use crate::traits::{DEFAULT_HOST, EngineKind};

use super::types::ManagerState;

/// Versioned schema identifier for [`EngineSessionBridgeFile`].
pub const ENGINE_SESSION_SCHEMA_V1: &str = "speedia.engine_session.v1";

/// Maximum permitted serialized size for `engine_session.json` (4 KiB).
pub const MAX_ENGINE_SESSION_BYTES: u64 = 4096;

/// Ephemeral loopback session descriptor shared with same-user SpeedIA Router (`speedia.engine_session.v1`).
///
/// Always redacts `api_key` as `[REDACTED]` in `Debug` and `Display`, and never contains PII,
/// local model paths, binary paths, usernames, or hostnames.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EngineSessionBridgeFile {
    pub schema: String,
    pub engine_kind: EngineKind,
    pub host: String,
    pub port: u16,
    pub pid: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    pub started_at_unix_ms: u64,
}

impl fmt::Debug for EngineSessionBridgeFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EngineSessionBridgeFile")
            .field("schema", &self.schema)
            .field("engine_kind", &self.engine_kind)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("pid", &self.pid)
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .field("started_at_unix_ms", &self.started_at_unix_ms)
            .finish()
    }
}

impl fmt::Display for EngineSessionBridgeFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let key_state = if self.api_key.is_some() {
            "[REDACTED]"
        } else {
            "none"
        };
        write!(
            f,
            "EngineSessionBridgeFile(schema={}, kind={:?}, host={}, port={}, pid={}, api_key={}, started_at_unix_ms={})",
            self.schema,
            self.engine_kind,
            self.host,
            self.port,
            self.pid,
            key_state,
            self.started_at_unix_ms
        )
    }
}

fn is_valid_lowercase_hex_64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl EngineSessionBridgeFile {
    /// Validates every field of the `speedia.engine_session.v1` contract.
    ///
    /// Error messages never include the value of `api_key`.
    pub fn validate(&self) -> Result<(), EngineError> {
        validate_schema(&self.schema, ENGINE_SESSION_SCHEMA_V1)
            .map_err(|err| EngineError::InvalidConfig(err.to_string()))?;
        if self.host != DEFAULT_HOST {
            return Err(EngineError::InvalidConfig(format!(
                "engine session host must be 127.0.0.1, got '{}'",
                self.host
            )));
        }
        if self.port == 0 {
            return Err(EngineError::InvalidConfig(
                "engine session port must be greater than 0".to_owned(),
            ));
        }
        if self.pid == 0 {
            return Err(EngineError::InvalidConfig(
                "engine session pid must be greater than 0".to_owned(),
            ));
        }
        if self.started_at_unix_ms == 0 {
            return Err(EngineError::InvalidConfig(
                "engine session started_at_unix_ms must be greater than 0".to_owned(),
            ));
        }
        if self.engine_kind == EngineKind::Ollama && self.api_key.is_some() {
            return Err(EngineError::InvalidConfig(
                "engine session for ollama must omit api_key".to_owned(),
            ));
        }
        if let Some(ref key) = self.api_key
            && !is_valid_lowercase_hex_64(key)
        {
            return Err(EngineError::InvalidConfig(
                "engine session api_key must be exactly 64 lowercase hexadecimal characters"
                    .to_owned(),
            ));
        }
        Ok(())
    }
}

fn check_not_symlink_or_non_dir(dir: &Path, label: &str) -> Result<bool, EngineError> {
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if is_symlink_or_junction(&meta) || !meta.is_dir() {
                return Err(EngineError::VerificationFailed(format!(
                    "refusing symlinked or non-directory {label}"
                )));
            }
            Ok(true)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(EngineError::Runtime(format!(
            "failed to inspect {label}: {err}"
        ))),
    }
}

fn map_schema_err(err: CoreError) -> EngineError {
    match err {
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
    }
}

/// Returns `true` when `engine_session.json` exists as a regular non-symlink file inside a
/// regular non-symlink `config_dir`. Never follows symlinks or NTFS junctions.
pub fn is_engine_session_file_present(paths: &SpeediaPaths) -> bool {
    if paths.portable
        && let Some(data_root) = paths.config_dir.parent()
        && let Ok(meta) = fs::symlink_metadata(data_root)
        && (is_symlink_or_junction(&meta) || !meta.is_dir())
    {
        return false;
    }
    let Ok(dir_meta) = fs::symlink_metadata(&paths.config_dir) else {
        return false;
    };
    if is_symlink_or_junction(&dir_meta) || !dir_meta.is_dir() {
        return false;
    }
    let Ok(file_meta) = fs::symlink_metadata(paths.engine_session_path()) else {
        return false;
    };
    !is_symlink_or_junction(&file_meta) && file_meta.is_file()
}

/// Validates and atomically writes `engine_session.json` with owner-only permissions.
///
/// Rejects symlinked/junctioned parent directories or destination files, honors D18
/// newer-schema preservation, enforces [`MAX_ENGINE_SESSION_BYTES`], and never emits `api_key`
/// in errors.
pub fn write_engine_session_file(
    paths: &SpeediaPaths,
    session: &EngineSessionBridgeFile,
) -> Result<(), EngineError> {
    session.validate()?;

    if paths.portable
        && let Some(data_root) = paths.config_dir.parent()
    {
        let _ = check_not_symlink_or_non_dir(data_root, "portable data root")?;
    }
    let _ = check_not_symlink_or_non_dir(&paths.config_dir, "config directory")?;
    let _ = ensure_dir_secure(&paths.config_dir)?;

    let path = paths.engine_session_path();
    match fs::symlink_metadata(&path) {
        Ok(meta) => {
            if is_symlink_or_junction(&meta) || !meta.is_file() {
                return Err(EngineError::VerificationFailed(
                    "refusing symlinked or non-regular engine_session.json target".to_owned(),
                ));
            }
            ensure_writable_schema(&path, MAX_ENGINE_SESSION_BYTES, "engine_session", 1)
                .map_err(map_schema_err)?;
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(EngineError::Runtime(format!(
                "failed to inspect engine_session.json: {err}"
            )));
        }
    }

    let mut json = serde_json::to_string_pretty(session)
        .map_err(|err| EngineError::Runtime(format!("failed to serialize session file: {err}")))?;
    json.push('\n');
    let bytes = json.as_bytes();
    if bytes.len() as u64 > MAX_ENGINE_SESSION_BYTES {
        return Err(EngineError::InvalidConfig(format!(
            "engine session file exceeds maximum size of {MAX_ENGINE_SESSION_BYTES} bytes"
        )));
    }

    write_atomic_unique(&path, bytes).map_err(|err| {
        EngineError::Runtime(format!("failed to write engine_session.json: {err}"))
    })?;
    restrict_file_permissions(&path);
    Ok(())
}

/// Safely removes `engine_session.json` if present as a regular non-symlink file.
///
/// Ignores `NotFound`, rejects symlinked/junctioned parent directories or target files,
/// and leaves newer-schema files untouched per Decision D18.
pub fn remove_engine_session_file(paths: &SpeediaPaths) -> Result<(), EngineError> {
    if paths.portable
        && let Some(data_root) = paths.config_dir.parent()
        && !check_not_symlink_or_non_dir(data_root, "portable data root")?
    {
        return Ok(());
    }
    if !check_not_symlink_or_non_dir(&paths.config_dir, "config directory")? {
        return Ok(());
    }

    let path = paths.engine_session_path();
    match fs::symlink_metadata(&path) {
        Ok(meta) => {
            if is_symlink_or_junction(&meta) || !meta.is_file() {
                return Err(EngineError::VerificationFailed(
                    "refusing to remove symlinked or non-regular engine_session.json".to_owned(),
                ));
            }
            ensure_writable_schema(&path, MAX_ENGINE_SESSION_BYTES, "engine_session", 1)
                .map_err(map_schema_err)?;
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(EngineError::Runtime(format!(
                "failed to inspect engine_session.json: {err}"
            )));
        }
    }

    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(EngineError::Runtime(format!(
            "failed to remove engine_session.json: {err}"
        ))),
    }
}

/// Formats a sanitized non-fatal bridge error containing no `api_key` and no full user paths.
pub(super) fn format_sanitized_bridge_error(action: &str, err: &EngineError) -> String {
    match err {
        EngineError::VerificationFailed(_) => format!(
            "Warning: local router bridge {action} skipped because engine_session.json or its config directory failed safety verification (symlink or non-regular file)."
        ),
        EngineError::NewerSchema {
            found, expected, ..
        } => format!(
            "Warning: engine_session.json uses newer schema '{found}' (expected '{expected}'); leaving it untouched."
        ),
        _ => format!(
            "Warning: local router bridge could not {action} engine_session.json (filesystem or permission error)."
        ),
    }
}

/// Returns a strictly positive UNIX timestamp in milliseconds guaranteed to advance past `prev`.
pub(super) fn next_session_timestamp_ms(prev: Option<u64>) -> u64 {
    let now = now_unix_ms().max(1);
    match prev {
        Some(p) if now <= p => p.saturating_add(1),
        _ => now,
    }
}

/// Synchronizes `engine_session.json` on disk with the current [`ManagerState`].
///
/// Lock order: caller must NOT hold `state` lock. Acquires `session_bridge_io_lock`,
/// briefly reads `state`, performs non-fatal disk I/O outside `state`, then updates
/// `guard.router_bridge_active`.
pub(super) fn sync_session_bridge_from_state(
    paths: &SpeediaPaths,
    session_bridge_io_lock: &Mutex<()>,
    state: &Mutex<ManagerState>,
    logs: &EngineLogStore,
) {
    let _io_guard = session_bridge_io_lock
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    let desired_session = {
        let Ok(guard) = state.lock() else {
            return;
        };
        let bridge_enabled = guard
            .active_options
            .as_ref()
            .is_some_and(|opts| opts.allow_local_router_bridge);
        if bridge_enabled
            && is_engine_status_active(&guard.status)
            && let (Some(child), Some(cfg)) = (guard.child.as_ref(), guard.active_config.as_ref())
        {
            let api_key = if guard.active_kind == EngineKind::LlamaCpp {
                guard
                    .active_api_key
                    .as_ref()
                    .map(|k| k.expose_secret().to_owned())
            } else {
                None
            };
            Some(EngineSessionBridgeFile {
                schema: ENGINE_SESSION_SCHEMA_V1.to_owned(),
                engine_kind: guard.active_kind,
                host: cfg.host.clone(),
                port: cfg.port,
                pid: child.id(),
                api_key,
                started_at_unix_ms: guard
                    .session_started_at_unix_ms
                    .unwrap_or_else(|| next_session_timestamp_ms(None)),
            })
        } else {
            None
        }
    };

    let active_on_disk = match desired_session {
        Some(ref session) => match write_engine_session_file(paths, session) {
            Ok(()) => true,
            Err(err) => {
                logs.append(
                    LogStream::System,
                    format_sanitized_bridge_error("write", &err),
                );
                false
            }
        },
        None => {
            if let Err(err) = remove_engine_session_file(paths) {
                logs.append(
                    LogStream::System,
                    format_sanitized_bridge_error("remove", &err),
                );
            }
            false
        }
    };

    if let Ok(mut guard) = state.lock() {
        let still_active = active_on_disk
            && guard
                .active_options
                .as_ref()
                .is_some_and(|opts| opts.allow_local_router_bridge)
            && guard.child.is_some()
            && is_engine_status_active(&guard.status);
        guard.router_bridge_active = still_active;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_hex_key() -> String {
        "0123456789abcdef".repeat(4)
    }

    fn sample_llama_session(api_key: Option<String>) -> EngineSessionBridgeFile {
        EngineSessionBridgeFile {
            schema: ENGINE_SESSION_SCHEMA_V1.to_owned(),
            engine_kind: EngineKind::LlamaCpp,
            host: "127.0.0.1".to_owned(),
            port: 8080,
            pid: 12345,
            api_key,
            started_at_unix_ms: 1_798_687_691_000,
        }
    }

    #[test]
    fn json_contract_matches_exact_schema_and_rejects_unknown_fields() {
        let key = sample_hex_key();
        let with_key = sample_llama_session(Some(key.clone()));
        let json = serde_json::to_string(&with_key).expect("serialize llama session");
        let parsed: serde_json::Value = serde_json::from_str(&json).expect("parse json");
        assert_eq!(parsed["schema"], "speedia.engine_session.v1");
        assert_eq!(parsed["engine_kind"], "llama_cpp");
        assert_eq!(parsed["host"], "127.0.0.1");
        assert_eq!(parsed["port"], 8080);
        assert_eq!(parsed["pid"], 12345);
        assert_eq!(parsed["api_key"], key);
        assert_eq!(parsed["started_at_unix_ms"], 1_798_687_691_000_u64);

        let without_key = sample_llama_session(None);
        let json_no_key = serde_json::to_string(&without_key).expect("serialize no key");
        assert!(
            !json_no_key.contains("api_key"),
            "api_key must be omitted when None: {json_no_key}"
        );

        let ollama = EngineSessionBridgeFile {
            engine_kind: EngineKind::Ollama,
            api_key: None,
            ..sample_llama_session(None)
        };
        let ollama_json = serde_json::to_string(&ollama).expect("serialize ollama");
        let ollama_val: serde_json::Value = serde_json::from_str(&ollama_json).expect("parse");
        assert_eq!(ollama_val["engine_kind"], "ollama");
        assert!(ollama_val.get("api_key").is_none());

        let with_unknown = format!(
            r#"{{
                "schema": "speedia.engine_session.v1",
                "engine_kind": "llama_cpp",
                "host": "127.0.0.1",
                "port": 8080,
                "pid": 12345,
                "api_key": "{key}",
                "started_at_unix_ms": 1798687691000,
                "model_path": "/secret/path.gguf"
            }}"#
        );
        assert!(
            serde_json::from_str::<EngineSessionBridgeFile>(&with_unknown).is_err(),
            "deny_unknown_fields must reject extra fields such as model_path"
        );
    }

    #[test]
    fn debug_and_display_redact_api_key_completely() {
        let key = sample_hex_key();
        let session = sample_llama_session(Some(key.clone()));
        let dbg = format!("{session:?}");
        let disp = format!("{session}");
        assert!(dbg.contains("[REDACTED]"));
        assert!(!dbg.contains(&key));
        assert!(disp.contains("[REDACTED]"));
        assert!(!disp.contains(&key));
    }

    #[test]
    fn validate_enforces_all_contract_invariants_without_leaking_key() {
        assert!(
            sample_llama_session(Some(sample_hex_key()))
                .validate()
                .is_ok()
        );
        assert!(sample_llama_session(None).validate().is_ok());

        let mut bad_schema = sample_llama_session(None);
        bad_schema.schema = "speedia.engine_session.v2".to_owned();
        assert!(bad_schema.validate().is_err());

        for host in ["localhost", "::1", "0.0.0.0", "192.168.1.10"] {
            let mut bad_host = sample_llama_session(None);
            bad_host.host = host.to_owned();
            assert!(
                bad_host.validate().is_err(),
                "host '{host}' must be rejected"
            );
        }

        let mut bad_port = sample_llama_session(None);
        bad_port.port = 0;
        assert!(bad_port.validate().is_err());

        let mut bad_pid = sample_llama_session(None);
        bad_pid.pid = 0;
        assert!(bad_pid.validate().is_err());

        let mut bad_ts = sample_llama_session(None);
        bad_ts.started_at_unix_ms = 0;
        assert!(bad_ts.validate().is_err());

        let ollama_with_key = EngineSessionBridgeFile {
            engine_kind: EngineKind::Ollama,
            api_key: Some(sample_hex_key()),
            ..sample_llama_session(None)
        };
        assert!(ollama_with_key.validate().is_err());

        for bad_key in [
            "0123".to_owned(),
            "A".repeat(64),
            "g".repeat(64),
            format!("{} ", "0".repeat(63)),
            format!("{}\n", "0".repeat(63)),
        ] {
            let bad = sample_llama_session(Some(bad_key.clone()));
            let err = bad.validate().expect_err("invalid key must be rejected");
            assert!(
                !err.to_string().contains(&bad_key),
                "validation error must not echo key"
            );
        }
    }

    #[test]
    fn write_remove_permissions_and_d18_preservation() {
        let root =
            std::env::temp_dir().join(format!("speedia_session_bridge_io_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);

        // Removing missing file is a no-op.
        remove_engine_session_file(&paths).expect("remove when missing");
        assert!(!is_engine_session_file_present(&paths));

        let session = sample_llama_session(Some(sample_hex_key()));
        write_engine_session_file(&paths, &session).expect("write session");
        assert!(is_engine_session_file_present(&paths));

        let path = paths.engine_session_path();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        #[cfg(target_os = "windows")]
        {
            assert!(
                crate::paths::has_protected_windows_dacl(&paths.config_dir)
                    .expect("inspect config_dir DACL")
            );
        }

        let raw = fs::read_to_string(&path).expect("read session");
        assert!((raw.len() as u64) <= MAX_ENGINE_SESSION_BYTES);
        let round_trip: EngineSessionBridgeFile =
            serde_json::from_str(&raw).expect("parse written session");
        assert_eq!(round_trip, session);

        remove_engine_session_file(&paths).expect("remove session");
        assert!(!path.exists());
        assert!(!is_engine_session_file_present(&paths));

        // D18: newer schema file stays untouched on both write and remove.
        let v2_bytes = br#"{"schema":"speedia.engine_session.v2","future":true}"#;
        fs::write(&path, v2_bytes).expect("write v2");
        assert!(matches!(
            write_engine_session_file(&paths, &session),
            Err(EngineError::NewerSchema { .. })
        ));
        assert!(matches!(
            remove_engine_session_file(&paths),
            Err(EngineError::NewerSchema { .. })
        ));
        assert_eq!(fs::read(&path).expect("v2 untouched"), v2_bytes);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn write_and_remove_fail_closed_on_symlinks_junctions_and_directories() {
        let root = std::env::temp_dir().join(format!(
            "speedia_session_bridge_symlink_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        paths.ensure_dirs().expect("ensure dirs");

        let session = sample_llama_session(Some(sample_hex_key()));
        let path = paths.engine_session_path();

        // Directory occupying engine_session.json -> rejected fail-closed.
        fs::create_dir_all(&path).expect("create blocking dir");
        assert!(!is_engine_session_file_present(&paths));
        assert!(matches!(
            write_engine_session_file(&paths, &session),
            Err(EngineError::VerificationFailed(_))
        ));
        assert!(matches!(
            remove_engine_session_file(&paths),
            Err(EngineError::VerificationFailed(_))
        ));
        fs::remove_dir(&path).expect("remove blocking dir");

        // File symlink -> rejected fail-closed when OS allows creating symlinks.
        let outside = root.join("outside_target.json");
        fs::write(&outside, b"keep-me").expect("write outside target");
        let created_file_symlink = {
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(&outside, &path).is_ok()
            }
            #[cfg(windows)]
            {
                std::os::windows::fs::symlink_file(&outside, &path).is_ok()
            }
        };
        if created_file_symlink {
            assert!(!is_engine_session_file_present(&paths));
            assert!(matches!(
                write_engine_session_file(&paths, &session),
                Err(EngineError::VerificationFailed(_))
            ));
            assert!(matches!(
                remove_engine_session_file(&paths),
                Err(EngineError::VerificationFailed(_))
            ));
            assert_eq!(fs::read(&outside).expect("outside intact"), b"keep-me");
            let _ = fs::remove_file(&path);
        }

        // Symlinked / junctioned config_dir -> rejected fail-closed.
        let real_cfg = root.join("real_cfg");
        fs::create_dir_all(&real_cfg).expect("create real_cfg");
        let j_paths = SpeediaPaths {
            config_dir: root.join("linked_cfg"),
            ..paths.clone()
        };
        let created_dir_link = {
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(&real_cfg, &j_paths.config_dir).is_ok()
            }
            #[cfg(windows)]
            {
                let status = std::process::Command::new("cmd")
                    .args(["/C", "mklink", "/J"])
                    .arg(&j_paths.config_dir)
                    .arg(&real_cfg)
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status();
                status.is_ok_and(|s| s.success())
            }
        };
        if created_dir_link {
            assert!(!is_engine_session_file_present(&j_paths));
            assert!(matches!(
                write_engine_session_file(&j_paths, &session),
                Err(EngineError::VerificationFailed(_))
            ));
            assert!(matches!(
                remove_engine_session_file(&j_paths),
                Err(EngineError::VerificationFailed(_))
            ));
            assert!(!real_cfg.join("engine_session.json").exists());
            let _ = fs::remove_dir(&j_paths.config_dir);
        }

        let _ = fs::remove_dir_all(&root);
    }
}
