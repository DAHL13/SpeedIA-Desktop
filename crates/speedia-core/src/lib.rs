//! Pure, OS- and UI-agnostic core domain types and helpers for SpeedIA.

pub mod catalog;
pub mod engine_config;
pub mod error;
pub mod gguf;
pub mod hardware;
pub mod heuristics;
pub mod planner;
pub mod profile;
pub mod restore;
pub mod tuner;

pub use error::CoreError;

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

static QUARANTINE_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Reads a UTF-8 file from disk while enforcing a strict upper bound of `max_bytes`.
pub fn read_bounded_utf8_file(path: &Path, max_bytes: u64) -> Result<String, CoreError> {
    let file = File::open(path)?;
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
    std::fs::rename(path, &backup).ok()?;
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
}
