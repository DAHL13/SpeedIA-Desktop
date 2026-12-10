//! Versioned user and built-in tuning profiles (`speedia.profile.v1`, `speedia.profile_store.v1`).

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::engine_config::{EngineConfig, SupportedFlags};
use crate::gguf::ModelInfo;
use crate::hardware::{HardwareFingerprint, PowerState};
use crate::heuristics::{HeuristicNote, suggest_config};
use crate::planner::MemoryPlan;
use crate::restore::now_unix_ms;
use crate::{
    CoreError, OptimizationGoal, quarantine_corrupt_file, read_bounded_utf8_file, validate_schema,
};

/// Maximum size permitted when importing a standalone profile JSON file (256 KiB).
pub const MAX_IMPORT_PROFILE_BYTES: u64 = 256 * 1024;

/// Maximum size permitted when loading `profiles.json` (2 MiB).
pub const MAX_PROFILE_STORE_BYTES: u64 = 2 * 1024 * 1024;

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
        if self.id.trim().is_empty() {
            return Err(CoreError::Validation(
                "profile id must not be empty".to_owned(),
            ));
        }
        if self.name.trim().is_empty() {
            return Err(CoreError::Validation(
                "profile name must not be empty".to_owned(),
            ));
        }
        self.config.validate_parameters()?;
        if let Some(bench) = &self.bench_result {
            validate_schema(&bench.schema, BENCH_RESULT_SCHEMA_V1)?;
            bench.config.validate_parameters()?;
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

    /// Atomically exports this profile to `path`.
    pub fn export_to_path(&self, path: &Path) -> Result<(), CoreError> {
        let payload = self.to_export_json()?;
        write_atomic(path, payload.as_bytes())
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
        if self.active_profile_id.trim().is_empty() {
            return Err(CoreError::Validation(
                "active_profile_id must not be empty".to_owned(),
            ));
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

    /// Loads `profiles.json`, or quarantines a corrupt file to `<path>.corrupt.*.bak`
    /// and returns a fresh store + warning so built-in profiles remain usable.
    pub fn load_or_quarantine(path: &Path) -> (Self, Option<(PathBuf, String)>) {
        match Self::load_from_path(path) {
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
        }
    }

    /// Atomically persists `profiles.json` to `path`.
    pub fn save_to_path(&self, path: &Path) -> Result<(), CoreError> {
        self.validate()?;
        let payload = serde_json::to_string_pretty(self)?;
        write_atomic(path, payload.as_bytes())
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
        profile.builtin = false;
        profile.config.model_path.clear();
        if is_builtin_profile_id(&profile.id)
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
        let collapsed = slug
            .split('-')
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("-");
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

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), CoreError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let mut os_name = path.as_os_str().to_os_string();
    os_name.push(".tmp");
    let tmp_path = std::path::PathBuf::from(os_name);
    {
        let mut file = File::create(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    fs::rename(&tmp_path, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine_config::ENGINE_CONFIG_SCHEMA_V1;
    use crate::hardware::{CpuInfo, Detected, OsInfo, RamInfo};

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
}
