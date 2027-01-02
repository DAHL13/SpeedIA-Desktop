use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::engine_config::EngineConfig;
use crate::{
    CoreError, StateFileSchemaStatus, backup_legacy_schema_file, ensure_writable_schema,
    format_newer_schema_notice, inspect_state_file_schema, quarantine_corrupt_file,
    read_bounded_utf8_file, validate_schema, write_atomic_unique,
};

use super::cache::BenchCacheKey;
use super::parser::BenchMeasurement;
use super::profiles::validate_bench_measurement;
use super::types::{BenchTrial, TunerOptions};
use super::{MAX_TUNER_CHECKPOINT_BYTES, TUNER_CHECKPOINT_SCHEMA_V2};

/// Checkpoint persisted after each trial to allow clean cancellation and resumption.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TunerCheckpoint {
    pub schema: String,
    pub cache_key: BenchCacheKey,
    pub model_path: String,
    pub binary_path: String,
    pub options: TunerOptions,
    pub created_at_unix_ms: u64,
    pub updated_at_unix_ms: u64,
    pub elapsed_ms: u64,
    #[serde(default)]
    pub defaults_attempted: bool,
    #[serde(default)]
    pub seed_attempted: bool,
    #[serde(default)]
    pub defaults_config: Option<EngineConfig>,
    #[serde(default)]
    pub defaults_measurement: Option<BenchMeasurement>,
    pub baseline_config: Option<EngineConfig>,
    pub baseline_measurement: Option<BenchMeasurement>,
    pub current_best_config: Option<EngineConfig>,
    pub current_best_measurement: Option<BenchMeasurement>,
    pub current_step_index: u32,
    pub completed_trials: Vec<BenchTrial>,
    pub tested_signatures: Vec<String>,
    pub oom_ngl_ceiling: Option<u32>,
    #[serde(default)]
    pub last_ok_ngl: Option<u32>,
    #[serde(default)]
    pub step3_batch_done: bool,
    pub warnings: Vec<String>,
}

impl TunerCheckpoint {
    /// Validates checkpoint schema, embedded configs, and finite positive speeds.
    pub fn validate(&self) -> Result<(), CoreError> {
        validate_schema(&self.schema, TUNER_CHECKPOINT_SCHEMA_V2)?;
        if let Some(seed) = &self.options.seed_config {
            seed.validate()?;
        }
        if let Some(cfg) = &self.defaults_config {
            cfg.validate_parameters()?;
        }
        if let Some(meas) = &self.defaults_measurement {
            validate_bench_measurement(meas)?;
        }
        if let Some(cfg) = &self.baseline_config {
            cfg.validate_parameters()?;
        }
        if let Some(cfg) = &self.current_best_config {
            cfg.validate_parameters()?;
        }
        if let Some(meas) = &self.baseline_measurement {
            validate_bench_measurement(meas)?;
        }
        if let Some(meas) = &self.current_best_measurement {
            validate_bench_measurement(meas)?;
        }
        for trial in &self.completed_trials {
            trial.config.validate_parameters()?;
            if let Some(meas) = &trial.measurement {
                validate_bench_measurement(meas)?;
            }
        }
        Ok(())
    }

    /// Loads `tuner_checkpoint.json` if present, enforcing size bounds and full validation.
    pub fn load_from_path(path: &Path) -> Result<Option<Self>, CoreError> {
        if !path.is_file() {
            return Ok(None);
        }
        let raw = read_bounded_utf8_file(path, MAX_TUNER_CHECKPOINT_BYTES)?;
        let cp: Self = serde_json::from_str(&raw)?;
        cp.validate()?;
        Ok(Some(cp))
    }

    /// Loads `tuner_checkpoint.json`, preserving newer-schema files untouched (D18), backing up
    /// older-schema checkpoints to `.vN.bak` with an upgrade notice, and quarantining corrupt files
    /// to `.corrupt.*.bak`.
    pub fn load_or_quarantine(path: &Path) -> (Option<Self>, Option<String>) {
        match inspect_state_file_schema(
            path,
            MAX_TUNER_CHECKPOINT_BYTES,
            "tuner_checkpoint",
            2,
            None,
        ) {
            StateFileSchemaStatus::Newer { found_schema, .. } => (
                None,
                Some(format_newer_schema_notice(
                    "tuner_checkpoint.json",
                    &found_schema,
                    TUNER_CHECKPOINT_SCHEMA_V2,
                )),
            ),
            StateFileSchemaStatus::Older {
                found_schema,
                found_version,
                ..
            } => {
                let backup_note = match backup_legacy_schema_file(path, found_version) {
                    Some(bak) => format!(" Backed up legacy file to '{}'.", bak.display()),
                    None => String::new(),
                };
                (
                    None,
                    Some(format!(
                        "tuner_checkpoint.json uses legacy schema '{found_schema}' without llama.cpp defaults baseline; ignored so a fresh run can measure llama.cpp defaults.{backup_note}"
                    )),
                )
            }
            StateFileSchemaStatus::Missing
            | StateFileSchemaStatus::Current
            | StateFileSchemaStatus::CorruptOrInvalid => match Self::load_from_path(path) {
                Ok(cp) => (cp, None),
                Err(err) => {
                    let warning = match quarantine_corrupt_file(path) {
                        Some(bak) => format!(
                            "tuner_checkpoint.json was unreadable or invalid ({err}); backed up to '{}'.",
                            bak.display()
                        ),
                        None => format!("tuner_checkpoint.json was unreadable or invalid ({err})."),
                    };
                    (None, Some(warning))
                }
            },
        }
    }

    /// Atomically persists the checkpoint to `path`, refusing to overwrite newer-schema files (D18).
    pub fn save_to_path(&self, path: &Path) -> Result<(), CoreError> {
        ensure_writable_schema(path, MAX_TUNER_CHECKPOINT_BYTES, "tuner_checkpoint", 2)?;
        self.validate()?;
        let payload = serde_json::to_string_pretty(self)?;
        write_atomic_unique(path, payload.as_bytes())
    }

    /// Removes the checkpoint file if it exists, refusing to delete newer-schema files (D18).
    pub fn remove_file(path: &Path) -> Result<(), CoreError> {
        ensure_writable_schema(path, MAX_TUNER_CHECKPOINT_BYTES, "tuner_checkpoint", 2)?;
        if path.is_file() {
            fs::remove_file(path)?;
        }
        Ok(())
    }
}
