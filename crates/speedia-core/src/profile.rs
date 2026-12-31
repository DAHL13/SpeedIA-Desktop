//! Versioned user and built-in tuning profiles (`speedia.profile.v1`, `speedia.profile_store.v1`).

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::engine_config::{EngineConfig, SupportedFlags};
use crate::gguf::ModelInfo;
use crate::hardware::{HardwareFingerprint, PowerState};
use crate::heuristics::{HeuristicNote, suggest_config};
use crate::planner::MemoryPlan;
use crate::restore::now_unix_ms;
use crate::{
    CoreError, OptimizationGoal, StateFileSchemaStatus, backup_legacy_schema_file,
    ensure_writable_schema, format_newer_schema_notice, inspect_state_file_schema,
    quarantine_corrupt_file, read_bounded_utf8_file, validate_schema, write_atomic_unique,
};

/// Maximum size permitted when importing a standalone profile JSON file (256 KiB).
pub const MAX_IMPORT_PROFILE_BYTES: u64 = 256 * 1024;

/// Maximum size permitted when loading `profiles.json` (2 MiB).
pub const MAX_PROFILE_STORE_BYTES: u64 = 2 * 1024 * 1024;

/// Maximum length in bytes/chars for [`Profile::id`].
pub const MAX_PROFILE_ID_LEN: usize = 80;

/// Maximum length in Unicode scalar values for [`Profile::name`].
pub const MAX_PROFILE_NAME_LEN: usize = 100;

/// Maximum length in Unicode scalar values for [`Profile::description`].
pub const MAX_PROFILE_DESCRIPTION_LEN: usize = 500;

/// Maximum number of custom profiles retained in [`ProfileStore`].
pub const MAX_CUSTOM_PROFILES: usize = 200;

/// Returns `true` if `id` is a safe ASCII identifier (`[A-Za-z0-9:_-]+`, <= 80 bytes).
pub fn is_valid_profile_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_PROFILE_ID_LEN
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'_' | b'-'))
}

/// Versioned schema identifier for a single exported or stored [`Profile`].
pub const PROFILE_SCHEMA_V1: &str = "speedia.profile.v1";

/// Versioned schema identifier for persisted [`ProfileStore`] (`profiles.json`).
pub const PROFILE_STORE_SCHEMA_V1: &str = "speedia.profile_store.v1";

/// Versioned schema identifier for [`BenchResult`] (Section 4).
pub const BENCH_RESULT_SCHEMA_V1: &str = "speedia.bench_result.v1";

/// Stable ID for the built-in Fast heuristic profile.
pub const BUILTIN_PROFILE_FAST_ID: &str = "builtin:fast";

/// Stable ID for the built-in Long Context heuristic profile.
pub const BUILTIN_PROFILE_LONG_CONTEXT_ID: &str = "builtin:long_context";

/// Stable ID for the built-in Lightweight heuristic profile.
pub const BUILTIN_PROFILE_LIGHTWEIGHT_ID: &str = "builtin:lightweight";

/// Optional benchmark evidence attached to a profile (populated in Stage 5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchResult {
    pub schema: String,
    pub config: EngineConfig,
    pub pp_tokens_per_sec: f64,
    pub tg_tokens_per_sec: f64,
    pub repetitions: u32,
    pub power_state: Option<PowerState>,
    pub engine_version: Option<String>,
    /// True when speeds were estimated/derived rather than directly measured with this config (D12).
    #[serde(default)]
    pub is_estimated: bool,
}

/// Named configuration profile (built-in heuristic or user-saved JSON preset).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    pub schema: String,
    pub id: String,
    pub name: String,
    pub goal: OptimizationGoal,
    pub builtin: bool,
    pub description: Option<String>,
    pub config: EngineConfig,
    #[serde(default)]
    pub bench_result: Option<BenchResult>,
    #[serde(default)]
    pub updated_at_unix_ms: u64,
}

impl Profile {
    /// Validates schema version, identity fields, parameter bounds, and optional bench schema.
    pub fn validate(&self) -> Result<(), CoreError> {
        validate_schema(&self.schema, PROFILE_SCHEMA_V1)?;
        if !is_valid_profile_id(&self.id) {
            return Err(CoreError::Validation(format!(
                "profile id must be 1..={MAX_PROFILE_ID_LEN} characters from [A-Za-z0-9:_-]"
            )));
        }
        let trimmed_name = self.name.trim();
        if trimmed_name.is_empty() {
            return Err(CoreError::Validation(
                "profile name must not be empty".to_owned(),
            ));
        }
        if self.name.chars().count() > MAX_PROFILE_NAME_LEN {
            return Err(CoreError::Validation(format!(
                "profile name exceeds maximum length of {MAX_PROFILE_NAME_LEN} characters"
            )));
        }
        if crate::has_control_or_bidi(&self.name) {
            return Err(CoreError::Validation(
                "profile name must not contain control or bidirectional override characters"
                    .to_owned(),
            ));
        }
        if let Some(desc) = &self.description {
            if desc.chars().count() > MAX_PROFILE_DESCRIPTION_LEN {
                return Err(CoreError::Validation(format!(
                    "profile description exceeds maximum length of {MAX_PROFILE_DESCRIPTION_LEN} characters"
                )));
            }
            if crate::has_control_or_bidi(desc) {
                return Err(CoreError::Validation(
                    "profile description must not contain control or bidirectional override characters"
                        .to_owned(),
                ));
            }
        }
        self.config.validate_parameters()?;
        if let Some(bench) = &self.bench_result {
            validate_schema(&bench.schema, BENCH_RESULT_SCHEMA_V1)?;
            bench.config.validate_parameters()?;
            if !bench.pp_tokens_per_sec.is_finite()
                || bench.pp_tokens_per_sec < 0.0
                || !bench.tg_tokens_per_sec.is_finite()
                || bench.tg_tokens_per_sec < 0.0
            {
                return Err(CoreError::Validation(
                    "profile bench_result speeds must be finite and non-negative".to_owned(),
                ));
            }
        }
        Ok(())
    }

    /// Serializes a shareable JSON profile while stripping machine-local `model_path`.
    pub fn to_export_json(&self) -> Result<String, CoreError> {
        self.validate()?;
        let mut exported = self.clone();
        exported.config.model_path.clear();
        if let Some(bench) = &mut exported.bench_result {
            bench.config.model_path.clear();
        }
        Ok(serde_json::to_string_pretty(&exported)?)
    }

    /// Parses and validates a profile JSON string (enforcing loopback host and parameter rules).
    pub fn from_json_str(raw: &str) -> Result<Self, CoreError> {
        let profile: Self = serde_json::from_str(raw)?;
        profile.validate()?;
        Ok(profile)
    }

    /// Atomically exports this profile to a user-selected `path` without altering parent permissions.
    pub fn export_to_path(&self, path: &Path) -> Result<(), CoreError> {
        let payload = self.to_export_json()?;
        crate::write_atomic_user_file(path, payload.as_bytes())
    }

    /// Imports and validates a bounded profile JSON file from `path`.
    pub fn import_from_path(path: &Path) -> Result<Self, CoreError> {
        let raw = read_bounded_utf8_file(path, MAX_IMPORT_PROFILE_BYTES)?;
        Self::from_json_str(&raw)
    }

    /// Clones `self.config` with `model_path` populated for command preview or launching.
    pub fn config_for_model(&self, model_path: &str) -> EngineConfig {
        let mut cfg = self.config.clone();
        cfg.model_path = model_path.to_owned();
        cfg
    }
}

/// Profile paired with its memory fit analysis and heuristic notes for a specific host/model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedProfile {
    pub profile: Profile,
    pub plan: Option<MemoryPlan>,
    pub notes: Vec<HeuristicNote>,
}

/// Persisted custom profile store (`profiles.json`) tracking the active profile ID.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProfileStore {
    pub schema: String,
    pub active_profile_id: String,
    #[serde(default)]
    pub custom_profiles: Vec<Profile>,
}

impl Default for ProfileStore {
    fn default() -> Self {
        Self::new()
    }
}

impl ProfileStore {
    /// Creates an empty v1 store defaulting to [`BUILTIN_PROFILE_FAST_ID`].
    pub fn new() -> Self {
        Self {
            schema: PROFILE_STORE_SCHEMA_V1.to_owned(),
            active_profile_id: BUILTIN_PROFILE_FAST_ID.to_owned(),
            custom_profiles: Vec::new(),
        }
    }

    /// Validates store schema, unique IDs, and all stored custom profiles.
    pub fn validate(&self) -> Result<(), CoreError> {
        validate_schema(&self.schema, PROFILE_STORE_SCHEMA_V1)?;
        if !is_valid_profile_id(&self.active_profile_id) {
            return Err(CoreError::Validation(
                "active_profile_id must be a valid profile identifier".to_owned(),
            ));
        }
        if self.custom_profiles.len() > MAX_CUSTOM_PROFILES {
            return Err(CoreError::Validation(format!(
                "profiles store exceeds maximum of {MAX_CUSTOM_PROFILES} custom profiles"
            )));
        }
        let mut seen_ids = HashSet::new();
        for profile in &self.custom_profiles {
            if is_builtin_profile_id(&profile.id) || profile.builtin {
                return Err(CoreError::Validation(format!(
                    "custom profile '{}' cannot reuse a built-in profile id",
                    profile.id
                )));
            }
            if !seen_ids.insert(profile.id.as_str()) {
                return Err(CoreError::Validation(format!(
                    "duplicate custom profile id '{}' in profiles store",
                    profile.id
                )));
            }
            profile.validate()?;
        }
        Ok(())
    }

    /// Loads `profiles.json` from `path` with size bounds, returning defaults when absent.
    pub fn load_from_path(path: &Path) -> Result<Self, CoreError> {
        if !path.exists() {
            return Ok(Self::new());
        }
        let raw = read_bounded_utf8_file(path, MAX_PROFILE_STORE_BYTES)?;
        let store: Self = serde_json::from_str(&raw)?;
        store.validate()?;
        Ok(store)
    }

    /// Loads `profiles.json`, preserving newer-schema files untouched (D18), backing up
    /// older-schema stores to `.vN.bak`, or quarantining corrupt files to `<path>.corrupt.*.bak`
    /// so built-in profiles remain usable.
    pub fn load_or_quarantine(path: &Path) -> (Self, Option<(PathBuf, String)>) {
        match inspect_state_file_schema(
            path,
            MAX_PROFILE_STORE_BYTES,
            "profile_store",
            1,
            Some("custom_profiles"),
        ) {
            StateFileSchemaStatus::Newer { found_schema, .. } => (
                Self::new(),
                Some((
                    path.to_path_buf(),
                    format_newer_schema_notice(
                        "profiles.json",
                        &found_schema,
                        PROFILE_STORE_SCHEMA_V1,
                    ),
                )),
            ),
            StateFileSchemaStatus::Older {
                found_schema,
                found_version,
                ..
            } => {
                let backup = backup_legacy_schema_file(path, found_version);
                let msg = match &backup {
                    Some(bak) => format!(
                        "profiles.json uses legacy schema '{found_schema}'; backed up legacy file to '{}' and reset to built-in profiles.",
                        bak.display()
                    ),
                    None => format!(
                        "profiles.json uses legacy schema '{found_schema}'; continuing with built-in profiles."
                    ),
                };
                (
                    Self::new(),
                    Some((backup.unwrap_or_else(|| path.to_path_buf()), msg)),
                )
            }
            StateFileSchemaStatus::Missing
            | StateFileSchemaStatus::Current
            | StateFileSchemaStatus::CorruptOrInvalid => match Self::load_from_path(path) {
                Ok(store) => (store, None),
                Err(err) => {
                    let backup = quarantine_corrupt_file(path);
                    let msg = match &backup {
                        Some(bak) => format!(
                            "profiles.json was unreadable or invalid ({err}); backed up to '{}' and reset to built-in profiles.",
                            bak.display()
                        ),
                        None => format!(
                            "profiles.json was unreadable or invalid ({err}); continuing with built-in profiles."
                        ),
                    };
                    (
                        Self::new(),
                        Some((backup.unwrap_or_else(|| path.to_path_buf()), msg)),
                    )
                }
            },
        }
    }

    /// Atomically persists `profiles.json` to `path`, refusing to overwrite newer-schema files (D18).
    pub fn save_to_path(&self, path: &Path) -> Result<(), CoreError> {
        ensure_writable_schema(path, MAX_PROFILE_STORE_BYTES, "profile_store", 1)?;
        self.validate()?;
        let payload = serde_json::to_string_pretty(self)?;
        write_atomic_unique(path, payload.as_bytes())
    }

    /// Ensures `active_profile_id` points to either a built-in ID or an existing custom profile.
    pub fn resolve_active_profile_id(&self) -> String {
        if is_builtin_profile_id(&self.active_profile_id)
            || self
                .custom_profiles
                .iter()
                .any(|p| p.id == self.active_profile_id)
        {
            self.active_profile_id.clone()
        } else {
            BUILTIN_PROFILE_FAST_ID.to_owned()
        }
    }

    /// Creates or updates a custom profile, normalizing `builtin = false` and returning its ID.
    pub fn upsert_custom(&mut self, mut profile: Profile) -> Result<String, CoreError> {
        profile.builtin = false;
        if profile.id.trim().is_empty() || is_builtin_profile_id(&profile.id) {
            profile.id = self.unique_custom_id(&profile.name);
        }
        if profile.updated_at_unix_ms == 0 {
            profile.updated_at_unix_ms = now_unix_ms();
        }
        profile.config.model_path.clear();
        profile.validate()?;

        let id = profile.id.clone();
        if let Some(existing) = self.custom_profiles.iter_mut().find(|p| p.id == id) {
            *existing = profile;
        } else {
            if self.custom_profiles.len() >= MAX_CUSTOM_PROFILES {
                return Err(CoreError::Validation(format!(
                    "cannot store more than {MAX_CUSTOM_PROFILES} custom profiles"
                )));
            }
            self.custom_profiles.push(profile);
        }
        Ok(id)
    }

    /// Deletes a custom profile by ID, resetting `active_profile_id` to Fast if it was active.
    pub fn delete_custom(&mut self, id: &str) -> Result<bool, CoreError> {
        if is_builtin_profile_id(id) {
            return Err(CoreError::Validation(
                "cannot delete a built-in profile".to_owned(),
            ));
        }
        let before = self.custom_profiles.len();
        self.custom_profiles.retain(|p| p.id != id);
        let removed = self.custom_profiles.len() < before;
        if removed && self.active_profile_id == id {
            self.active_profile_id = BUILTIN_PROFILE_FAST_ID.to_owned();
        }
        Ok(removed)
    }

    /// Imports a validated profile into `custom_profiles`, assigning a non-colliding ID when needed.
    pub fn import_profile(&mut self, mut profile: Profile) -> Result<String, CoreError> {
        profile.validate()?;
        if self.custom_profiles.len() >= MAX_CUSTOM_PROFILES {
            return Err(CoreError::Validation(format!(
                "cannot store more than {MAX_CUSTOM_PROFILES} custom profiles"
            )));
        }
        profile.builtin = false;
        profile.config.model_path.clear();
        if !profile.id.starts_with("custom:")
            || is_builtin_profile_id(&profile.id)
            || self.custom_profiles.iter().any(|p| p.id == profile.id)
        {
            profile.id = self.unique_custom_id(&profile.name);
        }
        profile.updated_at_unix_ms = now_unix_ms();
        let id = profile.id.clone();
        self.custom_profiles.push(profile);
        Ok(id)
    }

    fn unique_custom_id(&self, name: &str) -> String {
        let slug: String = name
            .trim()
            .to_ascii_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let collapsed: String = slug
            .split('-')
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("-")
            .chars()
            .take(60)
            .collect();
        let collapsed = collapsed.trim_end_matches('-');
        let base = if collapsed.is_empty() {
            "custom:profile".to_owned()
        } else {
            format!("custom:{collapsed}")
        };

        if !is_builtin_profile_id(&base) && !self.custom_profiles.iter().any(|p| p.id == base) {
            return base;
        }
        for idx in 2_u32.. {
            let candidate = format!("{base}-{idx}");
            if !self.custom_profiles.iter().any(|p| p.id == candidate) {
                return candidate;
            }
        }
        unreachable!()
    }
}

/// Returns `true` if `id` identifies one of the three built-in profiles.
pub fn is_builtin_profile_id(id: &str) -> bool {
    builtin_goal_for_id(id).is_some()
}

/// Maps a built-in profile ID (or goal shorthand like `fast`) to its [`OptimizationGoal`].
pub fn builtin_goal_for_id(id: &str) -> Option<OptimizationGoal> {
    match id.trim() {
        BUILTIN_PROFILE_FAST_ID | "fast" => Some(OptimizationGoal::Fast),
        BUILTIN_PROFILE_LONG_CONTEXT_ID | "long_context" | "long-context" => {
            Some(OptimizationGoal::LongContext)
        }
        BUILTIN_PROFILE_LIGHTWEIGHT_ID | "lightweight" => Some(OptimizationGoal::Lightweight),
        _ => None,
    }
}

/// Returns the canonical built-in profile ID for `goal`.
pub fn builtin_id_for_goal(goal: OptimizationGoal) -> &'static str {
    match goal {
        OptimizationGoal::Fast => BUILTIN_PROFILE_FAST_ID,
        OptimizationGoal::LongContext => BUILTIN_PROFILE_LONG_CONTEXT_ID,
        OptimizationGoal::Lightweight => BUILTIN_PROFILE_LIGHTWEIGHT_ID,
    }
}

/// Resolves the three built-in profiles (`Fast`, `LongContext`, `Lightweight`) for `hardware` and `model`.
pub fn resolve_builtin_profiles(
    hardware: &HardwareFingerprint,
    model: Option<&ModelInfo>,
    supported_flags: Option<&SupportedFlags>,
    host: &str,
    port: u16,
) -> Vec<ResolvedProfile> {
    let specs = [
        (
            OptimizationGoal::Fast,
            BUILTIN_PROFILE_FAST_ID,
            "Fast",
            "Maximum throughput with balanced 8K context and memory lock when headroom allows.",
        ),
        (
            OptimizationGoal::LongContext,
            BUILTIN_PROFILE_LONG_CONTEXT_ID,
            "Long Context",
            "Maximizes context window up to 32K using quantized KV cache (q8_0) when supported.",
        ),
        (
            OptimizationGoal::Lightweight,
            BUILTIN_PROFILE_LIGHTWEIGHT_ID,
            "Lightweight",
            "Lower RAM footprint, 2K context, and reduced threads for cooler, quieter operation.",
        ),
    ];

    specs
        .into_iter()
        .map(|(goal, id, name, description)| {
            let heuristic = suggest_config(hardware, model, goal, supported_flags, host, port);
            ResolvedProfile {
                profile: Profile {
                    schema: PROFILE_SCHEMA_V1.to_owned(),
                    id: id.to_owned(),
                    name: name.to_owned(),
                    goal,
                    builtin: true,
                    description: Some(description.to_owned()),
                    config: heuristic.config,
                    bench_result: None,
                    updated_at_unix_ms: 0,
                },
                plan: heuristic.plan,
                notes: heuristic.notes,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine_config::ENGINE_CONFIG_SCHEMA_V1;
    use crate::hardware::{CpuInfo, Detected, OsInfo, RamInfo};
    use std::fs;

    fn sample_hw() -> HardwareFingerprint {
        HardwareFingerprint {
            schema: crate::hardware::HARDWARE_SCHEMA_V1.to_owned(),
            cpu: CpuInfo {
                model: Detected::known("Test CPU".to_owned()),
                arch: "x86_64".to_owned(),
                physical_cores: Detected::known(6),
                logical_cores: Detected::known(12),
                instruction_sets: vec!["avx2".to_owned()],
            },
            ram: RamInfo {
                total_bytes: Detected::known(16 * 1024 * 1024 * 1024),
                available_bytes: Detected::known(12 * 1024 * 1024 * 1024),
                speed_mts: Detected::known(3200),
                channels: Detected::known(2),
                memory_type: Detected::known("DDR4".to_owned()),
                module_count: Detected::known(2),
            },
            gpus: Vec::new(),
            gpu_detection_note: None,
            gpu_detection_note_code: None,
            os: OsInfo {
                family: "windows".to_owned(),
                name: Detected::known("Windows 11".to_owned()),
                version: Detected::known("26300".to_owned()),
            },
            power: Detected::known(PowerState::Ac),
        }
    }

    fn custom_profile(id: &str, name: &str) -> Profile {
        let mut cfg = EngineConfig::new("C:\\secret\\local-model.gguf");
        cfg.threads = Some(4);
        cfg.ctx_size = Some(4096);
        Profile {
            schema: PROFILE_SCHEMA_V1.to_owned(),
            id: id.to_owned(),
            name: name.to_owned(),
            goal: OptimizationGoal::Fast,
            builtin: false,
            description: Some("Custom test profile".to_owned()),
            config: cfg,
            bench_result: None,
            updated_at_unix_ms: 123,
        }
    }

    #[test]
    fn profile_export_strips_local_path_and_import_enforces_loopback() {
        let profile = custom_profile("custom:test", "My Profile");
        let json = profile.to_export_json().expect("export json");
        let imported = Profile::from_json_str(&json).expect("import json");
        assert_eq!(imported.config.model_path, "");
        assert_eq!(imported.config.threads, Some(4));

        let mut bad_host = imported.clone();
        bad_host.config.host = "0.0.0.0".to_owned();
        let bad_json = serde_json::to_string(&bad_host).expect("serialize bad");
        assert!(matches!(
            Profile::from_json_str(&bad_json),
            Err(CoreError::Validation(_))
        ));

        let bad_schema = json.replacen(PROFILE_SCHEMA_V1, "speedia.profile.v0", 1);
        assert!(matches!(
            Profile::from_json_str(&bad_schema),
            Err(CoreError::InvalidSchema { .. })
        ));
    }

    #[test]
    fn profile_store_persists_atomically_and_deduplicates_imports() {
        let dir =
            std::env::temp_dir().join(format!("speedia_profile_store_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("profiles.json");

        let mut store = ProfileStore::load_from_path(&path).expect("missing store returns default");
        assert_eq!(store.active_profile_id, BUILTIN_PROFILE_FAST_ID);

        let id1 = store
            .upsert_custom(custom_profile("", "Laptop Quiet"))
            .expect("upsert 1");
        assert_eq!(id1, "custom:laptop-quiet");
        store.active_profile_id = id1.clone();

        // Importing a profile with a built-in ID or colliding ID assigns a fresh custom ID.
        let imported_builtin = Profile {
            schema: PROFILE_SCHEMA_V1.to_owned(),
            id: BUILTIN_PROFILE_FAST_ID.to_owned(),
            name: "Laptop Quiet".to_owned(),
            goal: OptimizationGoal::Fast,
            builtin: true,
            description: None,
            config: EngineConfig {
                schema: ENGINE_CONFIG_SCHEMA_V1.to_owned(),
                ..EngineConfig::default()
            },
            bench_result: None,
            updated_at_unix_ms: 1,
        };
        let id2 = store
            .import_profile(imported_builtin)
            .expect("import deduplicates");
        assert_eq!(id2, "custom:laptop-quiet-2");

        store.save_to_path(&path).expect("save store");
        let reloaded = ProfileStore::load_from_path(&path).expect("reload store");
        assert_eq!(reloaded.custom_profiles.len(), 2);
        assert_eq!(reloaded.resolve_active_profile_id(), id1);

        assert!(store.delete_custom(&id1).expect("delete active custom"));
        assert_eq!(store.active_profile_id, BUILTIN_PROFILE_FAST_ID);
        assert!(store.delete_custom(BUILTIN_PROFILE_FAST_ID).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_builtin_profiles_returns_three_ordered_presets() {
        let hw = sample_hw();
        let resolved = resolve_builtin_profiles(&hw, None, None, "127.0.0.1", 8080);
        assert_eq!(resolved.len(), 3);
        assert_eq!(resolved[0].profile.id, BUILTIN_PROFILE_FAST_ID);
        assert_eq!(resolved[1].profile.id, BUILTIN_PROFILE_LONG_CONTEXT_ID);
        assert_eq!(resolved[2].profile.id, BUILTIN_PROFILE_LIGHTWEIGHT_ID);
        assert!(resolved.iter().all(|r| r.profile.builtin));
    }

    #[test]
    fn profile_import_rejects_extra_args_and_non_127_hosts() {
        let injected = r#"{
            "schema": "speedia.profile.v1",
            "id": "custom:evil",
            "name": "Evil Profile",
            "goal": "fast",
            "builtin": false,
            "description": null,
            "config": {
                "schema": "speedia.engine_config.v1",
                "model_path": "",
                "host": "127.0.0.1",
                "port": 8080,
                "threads": 4,
                "gpu_layers": null,
                "ctx_size": 4096,
                "batch_size": null,
                "ubatch_size": null,
                "flash_attn": null,
                "cache_type_k": null,
                "cache_type_v": null,
                "no_mmap": false,
                "mlock": false,
                "cpu_moe": false,
                "n_cpu_moe": null,
                "override_tensors": [],
                "extra_args": ["--host", "0.0.0.0", "--path", "C:\\Users"]
            }
        }"#;
        assert!(Profile::from_json_str(injected).is_err());

        for host in ["localhost", "::1"] {
            let mut p = custom_profile("custom:test", "Host Test");
            p.config.host = host.to_owned();
            let raw = serde_json::to_string(&p).expect("serialize");
            assert!(
                Profile::from_json_str(&raw).is_err(),
                "profile with host '{host}' must be rejected"
            );
        }
    }

    #[test]
    fn profile_import_and_store_enforce_size_limits_and_unique_ids() {
        let dir = std::env::temp_dir().join(format!("speedia_h3_08_prof_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create dir");

        // Oversized import file (> 256 KiB) must be rejected before full read.
        let huge = dir.join("huge.json");
        let padding = " ".repeat(300 * 1024);
        let p = custom_profile("custom:ok", "Valid");
        let payload = format!("{padding}{}", p.to_export_json().expect("json"));
        fs::write(&huge, payload).expect("write huge");
        assert!(
            Profile::import_from_path(&huge).is_err(),
            "oversized profile JSON must be rejected"
        );

        // Duplicate custom IDs in ProfileStore must be rejected.
        let dup_store = ProfileStore {
            schema: PROFILE_STORE_SCHEMA_V1.to_owned(),
            active_profile_id: BUILTIN_PROFILE_FAST_ID.to_owned(),
            custom_profiles: vec![
                custom_profile("custom:dup", "First"),
                custom_profile("custom:dup", "Second"),
            ],
        };
        assert!(
            dup_store.validate().is_err(),
            "duplicate custom profile IDs must be rejected"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn profile_validate_enforces_safe_id_name_and_description_bounds() {
        for bad_id in [
            "../../CON",
            "custom/evil",
            "custom\\evil",
            "custom:bad*name",
            "custom:ctrl\nline",
            &"a".repeat(81),
        ] {
            let p = custom_profile(bad_id, "Valid Name");
            assert!(
                p.validate().is_err(),
                "profile id '{bad_id}' must be rejected"
            );
        }

        for bad_name in [
            "Bad\x07Name",
            "Line1\nLine2",
            "Spoof\u{202E}gpj.exe",
            "Iso\u{2066}name\u{2069}",
            "Rlm\u{200F}name",
            &"n".repeat(101),
        ] {
            let p = custom_profile("custom:ok", bad_name);
            assert!(
                p.validate().is_err(),
                "profile name of len {} must be rejected",
                bad_name.len()
            );
        }

        for bad_desc in [
            "Escape\x1b[31mRed",
            "Spoof\u{202E}desc",
            "Lrm\u{200E}desc",
            &"d".repeat(501),
        ] {
            let mut p = custom_profile("custom:ok", "Valid");
            p.description = Some(bad_desc.to_owned());
            assert!(
                p.validate().is_err(),
                "profile description of len {} must be rejected",
                bad_desc.len()
            );
        }

        // Generating a custom ID from a 100-char name must still stay within MAX_PROFILE_ID_LEN (80).
        let mut store = ProfileStore::new();
        let long_name = "a".repeat(100);
        let generated_id = store
            .upsert_custom(custom_profile("", &long_name))
            .expect("upsert with 100-char name succeeds");
        assert!(generated_id.len() <= 80);
    }

    #[test]
    fn concurrent_profile_store_saves_do_not_collide_on_fixed_tmp() {
        let dir = std::env::temp_dir().join(format!("speedia_h3_09_prof_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create dir");
        let path = dir.join("profiles.json");

        // Pre-occupy the deterministic legacy `<path>.tmp` file (simulating another writer
        // holding a directory or read-only collision at `<path>.tmp`). With unique temp names,
        // `save_to_path` must succeed without touching `<path>.tmp` and concurrent saves must
        // leave valid JSON and zero leftover `.tmp` files created by SpeedIA.
        let legacy_tmp = dir.join("profiles.json.tmp");
        fs::create_dir_all(&legacy_tmp).expect("create blocking legacy .tmp dir");

        let mut handles = Vec::new();
        for tid in 0..6_u32 {
            let p = path.clone();
            handles.push(std::thread::spawn(move || {
                for iter in 0..10_u32 {
                    let mut store = ProfileStore::new();
                    let name = format!("Worker {tid} Iter {iter}");
                    let _ = store.upsert_custom(custom_profile("", &name));
                    store.save_to_path(&p)?;
                }
                Ok::<(), CoreError>(())
            }));
        }
        for handle in handles {
            handle
                .join()
                .expect("worker thread panicked")
                .expect("concurrent save_to_path must succeed without fixed .tmp collision");
        }

        let reloaded =
            ProfileStore::load_from_path(&path).expect("reloaded profiles.json is valid");
        assert_eq!(reloaded.custom_profiles.len(), 1);
        let leftover_unique_tmps: Vec<_> = fs::read_dir(&dir)
            .expect("read dir")
            .filter_map(|e| e.ok())
            .filter(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                name.ends_with(".tmp") && name != "profiles.json.tmp"
            })
            .collect();
        assert!(
            leftover_unique_tmps.is_empty(),
            "leftover unique temp files found: {leftover_unique_tmps:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn e6_01_newer_schema_profiles_stay_untouched_legacy_backed_up_and_corrupt_quarantined() {
        let dir =
            std::env::temp_dir().join(format!("speedia_e6_01_profiles_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create dir");

        // 1. Newer schema (v99) stays byte-for-byte intact on load and save attempt.
        let v99_path = dir.join("profiles_v99.json");
        let v99_bytes = br#"{"schema":"speedia.profile_store.v99","future_profiles":"opaque"}"#;
        fs::write(&v99_path, v99_bytes).expect("write v99 profiles");
        let (store, warn) = ProfileStore::load_or_quarantine(&v99_path);
        assert!(store.custom_profiles.is_empty());
        let (_, warn_msg) = warn.expect("expected newer-schema warning");
        assert!(
            warn_msg.contains("newer version") && warn_msg.contains("speedia.profile_store.v99"),
            "unexpected warning: {warn_msg}"
        );
        assert_eq!(fs::read(&v99_path).expect("read v99"), v99_bytes);
        assert!(matches!(
            store.save_to_path(&v99_path),
            Err(CoreError::NewerSchema { .. })
        ));
        assert_eq!(
            fs::read(&v99_path).expect("read v99 after save attempt"),
            v99_bytes
        );

        // 2. Older schema (v0) preserved as *.v0.bak.
        let v0_path = dir.join("profiles_v0.json");
        let v0_bytes = br#"{"schema":"speedia.profile_store.v0","custom_profiles":[]}"#;
        fs::write(&v0_path, v0_bytes).expect("write v0 profiles");
        let (_, v0_warn) = ProfileStore::load_or_quarantine(&v0_path);
        assert!(v0_warn.is_some());
        let v0_bak = dir.join("profiles_v0.json.v0.bak");
        assert!(v0_bak.is_file());
        assert_eq!(fs::read(&v0_bak).expect("read v0 bak"), v0_bytes);

        // 3. Invalid JSON quarantined to *.corrupt.*.bak.
        let bad_path = dir.join("profiles_bad.json");
        fs::write(&bad_path, "{broken json").expect("write bad profiles");
        let (_, bad_warn) = ProfileStore::load_or_quarantine(&bad_path);
        assert!(bad_warn.is_some());
        assert!(!bad_path.exists());
        let files: Vec<String> = fs::read_dir(&dir)
            .expect("read dir")
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            files
                .iter()
                .any(|n| n.starts_with("profiles_bad.json.corrupt.") && n.ends_with(".bak")),
            "expected corrupt quarantine backup: {files:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
