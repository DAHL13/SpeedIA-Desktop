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

use serde::{Deserialize, Serialize};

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
