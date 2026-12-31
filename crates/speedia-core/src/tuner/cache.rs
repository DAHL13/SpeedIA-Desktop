use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::gguf::ModelInfo;
use crate::hardware::{HardwareFingerprint, PowerState};
use crate::profile::ResolvedProfile;
use crate::restore::now_unix_ms;
use crate::{
    CoreError, OptimizationGoal, StateFileSchemaStatus, backup_legacy_schema_file,
    ensure_writable_schema, format_newer_schema_notice, inspect_state_file_schema,
    quarantine_corrupt_file, read_bounded_utf8_file, validate_schema, write_atomic_unique,
};

use super::candidates::{
    BenchWorkload, compute_hardware_hash, format_workload_signature, hash_length_prefixed,
    hex_encode, normalize_backends,
};
use super::profiles::validate_tuner_report;
use super::types::TunerReport;
use super::{
    BASELINE_REFERENCE_LLAMA_DEFAULTS, BENCH_CACHE_SCHEMA_V2, MAX_BENCH_CACHE_BYTES,
    MAX_BENCH_CACHE_ENTRIES,
};

/// Cache key specified in Section 6.5 and D10:
/// model fast hash + quantization + engine version + engine backends + hardware hash + power state
/// (+ KV policy, goal, workload signature, and baseline reference).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BenchCacheKey {
    pub model_fast_hash: String,
    pub quantization: String,
    pub engine_version: String,
    #[serde(default)]
    pub engine_backends: Vec<String>,
    pub hardware_hash: String,
    pub power_state: String,
    #[serde(default)]
    pub allow_kv_quality_loss: bool,
    #[serde(default)]
    pub goal: Option<OptimizationGoal>,
    #[serde(default)]
    pub workload_signature: String,
    #[serde(default)]
    pub baseline_reference: String,
}

impl BenchCacheKey {
    /// Builds a [`BenchCacheKey`] from current model, engine, hardware, and KV policy.
    pub fn build(
        model: &ModelInfo,
        engine_version: Option<&str>,
        hardware: &HardwareFingerprint,
        allow_kv_quality_loss: bool,
    ) -> Self {
        Self::build_full(
            model,
            engine_version,
            &[],
            hardware,
            allow_kv_quality_loss,
            None,
            None,
        )
    }

    /// Builds a full [`BenchCacheKey`] including engine backends, goal, and workload signature.
    pub fn build_full(
        model: &ModelInfo,
        engine_version: Option<&str>,
        engine_backends: &[String],
        hardware: &HardwareFingerprint,
        allow_kv_quality_loss: bool,
        goal: Option<OptimizationGoal>,
        workload: Option<&BenchWorkload>,
    ) -> Self {
        let power_state = match hardware.power.as_option().copied() {
            Some(PowerState::Ac) => "ac",
            Some(PowerState::Battery) => "battery",
            None => "unknown",
        };
        Self {
            model_fast_hash: model.fast_hash.clone(),
            quantization: model.metadata.quantization.display_name(),
            engine_version: engine_version
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .unwrap_or("unknown")
                .to_owned(),
            engine_backends: normalize_backends(engine_backends),
            hardware_hash: compute_hardware_hash(hardware),
            power_state: power_state.to_owned(),
            allow_kv_quality_loss,
            goal,
            workload_signature: workload.map(format_workload_signature).unwrap_or_default(),
            baseline_reference: BASELINE_REFERENCE_LLAMA_DEFAULTS.to_owned(),
        }
    }

    /// Returns `true` when the environment, backends, model, baseline reference, and KV policy match
    /// (allowing profile hydration across goals/workloads while preventing backend or KV-policy bleed).
    pub fn matches_environment(&self, other: &Self) -> bool {
        self.matches_environment_ignoring_power_state(other)
            && self.power_state == other.power_state
    }

    /// Returns `true` when the model, quantization, engine version/backends, hardware hash,
    /// baseline reference, and KV policy match, ignoring `power_state` (used for display-only
    /// lookup in Decision D19, never for profile hydration).
    pub fn matches_environment_ignoring_power_state(&self, other: &Self) -> bool {
        self.model_fast_hash == other.model_fast_hash
            && self.quantization == other.quantization
            && self.engine_version == other.engine_version
            && self.engine_backends == other.engine_backends
            && self.hardware_hash == other.hardware_hash
            && self.allow_kv_quality_loss == other.allow_kv_quality_loss
            && self.baseline_reference == other.baseline_reference
    }

    /// Deterministic length-prefixed SHA-256 hex digest of all cache key components.
    pub fn digest(&self) -> String {
        let mut hasher = Sha256::new();
        hash_length_prefixed(&mut hasher, b"m:", self.model_fast_hash.as_bytes());
        hash_length_prefixed(&mut hasher, b"q:", self.quantization.as_bytes());
        hash_length_prefixed(&mut hasher, b"v:", self.engine_version.as_bytes());
        hasher.update(b"b:");
        hasher.update((self.engine_backends.len() as u64).to_le_bytes());
        for backend in &self.engine_backends {
            hash_length_prefixed(&mut hasher, b"bi:", backend.as_bytes());
        }
        hash_length_prefixed(&mut hasher, b"h:", self.hardware_hash.as_bytes());
        hash_length_prefixed(&mut hasher, b"p:", self.power_state.as_bytes());
        hash_length_prefixed(
            &mut hasher,
            b"k:",
            if self.allow_kv_quality_loss {
                b"1"
            } else {
                b"0"
            },
        );
        let goal_str = match self.goal {
            Some(OptimizationGoal::Fast) => "fast",
            Some(OptimizationGoal::LongContext) => "long_context",
            Some(OptimizationGoal::Lightweight) => "lightweight",
            None => "",
        };
        hash_length_prefixed(&mut hasher, b"g:", goal_str.as_bytes());
        hash_length_prefixed(&mut hasher, b"w:", self.workload_signature.as_bytes());
        hash_length_prefixed(&mut hasher, b"r:", self.baseline_reference.as_bytes());
        hex_encode(&hasher.finalize())
    }
}

fn default_true() -> bool {
    true
}

/// Persisted autotuner cache entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchCacheEntry {
    pub key: BenchCacheKey,
    pub key_digest: String,
    pub created_at_unix_ms: u64,
    #[serde(default = "default_true")]
    pub complete: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps_done: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps_total: Option<u32>,
    pub report: TunerReport,
}

/// Persistent cache of autotuner benchmark reports (`bench_cache.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchCacheStore {
    pub schema: String,
    #[serde(default)]
    pub entries: Vec<BenchCacheEntry>,
}

impl Default for BenchCacheStore {
    fn default() -> Self {
        Self::new()
    }
}

impl BenchCacheStore {
    /// Creates an empty v2 cache store.
    pub fn new() -> Self {
        Self {
            schema: BENCH_CACHE_SCHEMA_V2.to_owned(),
            entries: Vec::new(),
        }
    }

    /// Validates cache schema version, digests, finite speeds, and embedded configs/profiles.
    pub fn validate(&self) -> Result<(), CoreError> {
        validate_schema(&self.schema, BENCH_CACHE_SCHEMA_V2)?;
        if self.entries.len() > MAX_BENCH_CACHE_ENTRIES * 4 {
            return Err(CoreError::Validation(format!(
                "bench cache contains too many entries ({})",
                self.entries.len()
            )));
        }
        for entry in &self.entries {
            if entry.key_digest != entry.key.digest() {
                return Err(CoreError::Validation(
                    "bench cache entry key_digest does not match key".to_owned(),
                ));
            }
            validate_tuner_report(&entry.report)?;
        }
        Ok(())
    }

    /// Loads `bench_cache.json` from `path` with size bounds, returning an empty store when absent.
    pub fn load_from_path(path: &Path) -> Result<Self, CoreError> {
        if !path.is_file() {
            return Ok(Self::new());
        }
        let raw = read_bounded_utf8_file(path, MAX_BENCH_CACHE_BYTES)?;
        let store: Self = serde_json::from_str(&raw)?;
        store.validate()?;
        Ok(store)
    }

    /// Loads `bench_cache.json`, preserving newer-schema files untouched (D18), backing up
    /// older-schema caches to `.vN.bak` with an upgrade notice, and quarantining corrupt files
    /// to `.corrupt.*.bak` with a warning.
    pub fn load_or_quarantine(path: &Path) -> (Self, Option<String>) {
        match inspect_state_file_schema(
            path,
            MAX_BENCH_CACHE_BYTES,
            "bench_cache",
            2,
            Some("entries"),
        ) {
            StateFileSchemaStatus::Newer { found_schema, .. } => (
                Self::new(),
                Some(format_newer_schema_notice(
                    "bench_cache.json",
                    &found_schema,
                    BENCH_CACHE_SCHEMA_V2,
                )),
            ),
            StateFileSchemaStatus::Older {
                found_schema,
                found_version,
                item_count,
            } => {
                let legacy_count = item_count.unwrap_or(1);
                let backup_note = match backup_legacy_schema_file(path, found_version) {
                    Some(bak) => format!(" Backed up legacy file to '{}'.", bak.display()),
                    None => String::new(),
                };
                (
                    Self::new(),
                    Some(format!(
                        "bench_cache.json uses legacy schema '{found_schema}' without llama.cpp defaults baseline; invalidated {legacy_count} old entry(ies) and started a clean '{BENCH_CACHE_SCHEMA_V2}' cache.{backup_note}"
                    )),
                )
            }
            StateFileSchemaStatus::Missing
            | StateFileSchemaStatus::Current
            | StateFileSchemaStatus::CorruptOrInvalid => match Self::load_from_path(path) {
                Ok(store) => (store, None),
                Err(err) => {
                    let warning = match quarantine_corrupt_file(path) {
                        Some(bak) => format!(
                            "bench_cache.json was unreadable or invalid ({err}); backed up to '{}' and started a clean cache.",
                            bak.display()
                        ),
                        None => format!(
                            "bench_cache.json was unreadable or invalid ({err}); starting a clean cache."
                        ),
                    };
                    (Self::new(), Some(warning))
                }
            },
        }
    }

    /// Atomically persists `bench_cache.json` to `path`, refusing to overwrite newer-schema files (D18).
    pub fn save_to_path(&self, path: &Path) -> Result<(), CoreError> {
        ensure_writable_schema(path, MAX_BENCH_CACHE_BYTES, "bench_cache", 2)?;
        self.validate()?;
        let payload = serde_json::to_string_pretty(self)?;
        write_atomic_unique(path, payload.as_bytes())
    }

    /// Finds an exact match for `key`.
    pub fn find(&self, key: &BenchCacheKey) -> Option<&BenchCacheEntry> {
        let digest = key.digest();
        self.entries
            .iter()
            .find(|e| e.key_digest == digest && &e.key == key)
    }

    /// Finds a matching entry for the same model + quantization + engine + hardware + power state.
    ///
    /// Complete entries always take precedence over partial entries (D11).
    pub fn find_for_environment(&self, key: &BenchCacheKey) -> Option<&BenchCacheEntry> {
        let exact_digest = key.digest();
        self.entries
            .iter()
            .filter(|e| e.key.matches_environment(key))
            .max_by_key(|e| {
                let is_exact = e.key_digest == exact_digest && &e.key == key;
                (e.complete, is_exact, e.created_at_unix_ms)
            })
    }

    /// Finds the most recent **complete** entry matching the same environment under a **different**
    /// power state, returning the entry alongside its recorded `power_state` string (Decision D19).
    ///
    /// Intended solely for display in the Model Explorer; profile hydration for launching MUST
    /// continue using [`Self::find_for_environment`] (exact `power_state` match).
    pub fn find_for_environment_any_power_state(
        &self,
        key: &BenchCacheKey,
    ) -> Option<(&BenchCacheEntry, &str)> {
        self.entries
            .iter()
            .filter(|e| {
                e.complete
                    && e.key.matches_environment_ignoring_power_state(key)
                    && e.key.power_state != key.power_state
            })
            .max_by_key(|e| e.created_at_unix_ms)
            .map(|e| (e, e.key.power_state.as_str()))
    }

    /// Inserts or updates a cache entry for `report`, evicting oldest entries beyond [`MAX_BENCH_CACHE_ENTRIES`].
    ///
    /// D11 rule: a complete result always replaces a partial entry, while a partial result
    /// (`!report.completed || report.budget_exhausted`) **never** overwrites an existing complete entry.
    /// Returns `true` if the cache was updated, or `false` if an existing complete entry was preserved.
    pub fn upsert(&mut self, key: BenchCacheKey, report: TunerReport) -> bool {
        let digest = key.digest();
        let complete = report.completed && !report.budget_exhausted;
        let steps_done = report
            .steps_done
            .or_else(|| u32::try_from(report.trials.len()).ok());
        let steps_total = report.steps_total.or(steps_done);
        let entry = BenchCacheEntry {
            key: key.clone(),
            key_digest: digest.clone(),
            created_at_unix_ms: now_unix_ms(),
            complete,
            steps_done,
            steps_total,
            report,
        };
        if let Some(existing) = self
            .entries
            .iter_mut()
            .find(|e| e.key_digest == digest && e.key == key)
        {
            if existing.complete && !complete {
                return false;
            }
            *existing = entry;
        } else {
            self.entries.push(entry);
        }
        if self.entries.len() > MAX_BENCH_CACHE_ENTRIES {
            self.entries
                .sort_by_key(|a| std::cmp::Reverse((a.complete, a.created_at_unix_ms)));
            self.entries.truncate(MAX_BENCH_CACHE_ENTRIES);
        }
        true
    }

    /// Clears all entries.
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

/// Hydrates resolved built-in profiles in place from a cached [`TunerReport`], setting
/// `config.model_path` to the current `model_path` and preserving the target `host`/`port`.
///
/// Non-built-in profiles are left untouched. Returns the [`OptimizationGoal`]s hydrated from cache.
pub fn hydrate_builtin_profiles_from_report(
    profiles: &mut [ResolvedProfile],
    cached_report: &TunerReport,
    model_path: &str,
    host: &str,
    port: u16,
) -> Vec<OptimizationGoal> {
    let mut hydrated_goals = Vec::new();
    for resolved in profiles {
        if !resolved.profile.builtin {
            continue;
        }
        if let Some(tuned) = cached_report
            .profiles
            .iter()
            .find(|p| p.profile.goal == resolved.profile.goal)
        {
            let mut cfg = tuned.profile.config.clone();
            cfg.host = host.to_owned();
            cfg.port = port;
            cfg.model_path = model_path.to_owned();
            resolved.profile.config = cfg;
            resolved.profile.bench_result = tuned.profile.bench_result.clone().map(|mut br| {
                br.is_estimated |= tuned.estimated_only;
                br
            });
            resolved.profile.updated_at_unix_ms = tuned.profile.updated_at_unix_ms;
            resolved.plan = Some(tuned.plan.clone());
            hydrated_goals.push(resolved.profile.goal);
        }
    }
    hydrated_goals
}
