//! Engine discovery across user-specified paths, managed downloads, and system `PATH`.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf, Prefix};

use serde::{Deserialize, Serialize};
use speedia_core::models::{MAX_MODEL_FOLDERS, MAX_MODEL_PATH_LEN};
use speedia_core::restore::ProcessPriority;
use speedia_core::{
    CoreError, StateFileSchemaStatus, backup_legacy_schema_file, ensure_writable_schema,
    format_newer_schema_notice, inspect_state_file_schema, quarantine_corrupt_file,
    read_bounded_utf8_file, validate_schema, write_atomic_unique,
};

use crate::EngineError;
use crate::download::load_installed_manifest;
use crate::ollama::{DEFAULT_OLLAMA_PORT, validate_ollama_model_name};
use crate::paths::SpeediaPaths;
use crate::traits::{DEFAULT_HOST, DEFAULT_PORT, EngineKind};

/// Versioned schema identifier for [`EngineSettings`].
pub const ENGINE_SETTINGS_SCHEMA_V1: &str = "speedia.engine_settings.v1";

/// Maximum size permitted when loading `engine.json` (256 KiB).
pub const MAX_ENGINE_SETTINGS_BYTES: u64 = 256 * 1024;

/// Maximum auto-restart attempts permitted in `engine.json` and IPC options.
pub const MAX_RESTART_ATTEMPTS: u32 = 20;

/// Maximum allowed idle auto-unload timeout in seconds (24 hours).
pub const MAX_IDLE_TIMEOUT_SECS: u64 = 86_400;

/// Origin of a discovered `llama-server` executable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineSource {
    UserPath,
    ManagedDownload,
    SystemPath,
}

/// Wrapper proving that a `llama.cpp` executable has passed local-path validation
/// and fail-closed managed-engine acceptance checks before any subprocess spawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovedEngineBinary(PathBuf);

impl ApprovedEngineBinary {
    /// Verifies `path` against `paths` (fail-closed for binaries inside `paths.engines_dir`),
    /// canonicalizing the executable and rejecting symlinks that resolve to UNC/device targets.
    pub fn verify(paths: &SpeediaPaths, path: &Path) -> Result<Self, EngineError> {
        let canonical = verify_engine_execution_allowed_canonical(paths, path, None)?;
        Ok(Self(canonical))
    }

    /// Verifies `path` against `paths` and ensures the canonical target filename matches `expected_exe`.
    pub fn verify_expected_exe(
        paths: &SpeediaPaths,
        path: &Path,
        expected_exe: &str,
    ) -> Result<Self, EngineError> {
        let canonical = verify_engine_execution_allowed_canonical(paths, path, Some(expected_exe))?;
        Ok(Self(canonical))
    }

    /// Returns the verified canonical executable path.
    pub fn as_path(&self) -> &Path {
        &self.0
    }

    /// Consumes the wrapper and returns the inner canonical [`PathBuf`].
    pub fn into_path_buf(self) -> PathBuf {
        self.0
    }
}

/// Discovered `llama-server` installation candidate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredEngine {
    pub id: String,
    pub label: String,
    pub source: EngineSource,
    pub binary_path: PathBuf,
    pub tag: Option<String>,
    pub backend: Option<String>,
    #[serde(default)]
    pub asset_name: Option<String>,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub companion_asset_name: Option<String>,
    #[serde(default)]
    pub companion_sha256: Option<String>,
    pub accepted: bool,
}

const fn default_switch_power_plan() -> bool {
    true
}

const fn default_process_priority() -> ProcessPriority {
    #[cfg(target_os = "windows")]
    {
        ProcessPriority::AboveNormal
    }
    #[cfg(not(target_os = "windows"))]
    {
        ProcessPriority::Normal
    }
}

const fn default_ollama_port() -> u16 {
    DEFAULT_OLLAMA_PORT
}

const fn default_require_api_key() -> bool {
    true
}

/// Persisted user preferences for engine selection, lifecycle defaults, and OS safety settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineSettings {
    pub schema: String,
    pub custom_binary_path: Option<PathBuf>,
    pub selected_engine_id: Option<String>,
    pub host: String,
    pub port: u16,
    pub idle_timeout_secs: Option<u64>,
    pub auto_restart: bool,
    pub max_restart_attempts: u32,
    #[serde(default = "default_switch_power_plan")]
    pub switch_power_plan: bool,
    #[serde(default)]
    pub switch_power_plan_on_battery: bool,
    #[serde(default = "default_process_priority")]
    pub process_priority: ProcessPriority,
    #[serde(default)]
    pub system_dry_run: bool,
    #[serde(default)]
    pub last_model_path: Option<PathBuf>,
    #[serde(default)]
    pub model_folders: Vec<PathBuf>,
    /// Whether the optional loopback-only local web panel is enabled (Decision D29: disabled by default).
    #[serde(default)]
    pub web_panel_enabled: bool,
    /// Optional fixed port for the local web panel (`None` = OS-assigned random loopback port; `Some(0)` is rejected).
    #[serde(default)]
    pub web_panel_port: Option<u16>,
    /// Whether the first-run onboarding wizard has been completed or skipped by the user.
    #[serde(default)]
    pub onboarding_completed: bool,
    /// Selected inference backend family (`llama_cpp` by default, or `ollama`).
    #[serde(default)]
    pub active_engine_kind: EngineKind,
    /// Optional custom path to an `ollama(.exe)` binary.
    #[serde(default)]
    pub ollama_binary_path: Option<PathBuf>,
    /// Loopback TCP port for managed `ollama serve` (`11434` by default).
    #[serde(default = "default_ollama_port")]
    pub ollama_port: u16,
    /// Last selected Ollama model tag (e.g. `qwen2.5:3b`).
    #[serde(default)]
    pub ollama_model: Option<String>,
    /// Require an ephemeral per-session API key on `llama-server` (SPD-01, default: enabled).
    #[serde(default = "default_require_api_key")]
    pub require_api_key: bool,
    /// Allow local same-user SpeedIA Router to read ephemeral loopback session metadata (opt-in, default: false).
    #[serde(default)]
    pub allow_local_router_bridge: bool,
}

impl Default for EngineSettings {
    fn default() -> Self {
        Self {
            schema: ENGINE_SETTINGS_SCHEMA_V1.to_owned(),
            custom_binary_path: None,
            selected_engine_id: None,
            host: DEFAULT_HOST.to_owned(),
            port: DEFAULT_PORT,
            idle_timeout_secs: None,
            auto_restart: false,
            max_restart_attempts: 2,
            switch_power_plan: true,
            switch_power_plan_on_battery: false,
            process_priority: default_process_priority(),
            system_dry_run: false,
            last_model_path: None,
            model_folders: Vec::new(),
            web_panel_enabled: false,
            web_panel_port: None,
            onboarding_completed: false,
            active_engine_kind: EngineKind::LlamaCpp,
            ollama_binary_path: None,
            ollama_port: DEFAULT_OLLAMA_PORT,
            ollama_model: None,
            require_api_key: true,
            allow_local_router_bridge: false,
        }
    }
}

impl EngineSettings {
    /// Validates schema version, `127.0.0.1` host, non-zero port, bounded restart count, and local paths.
    pub fn validate(&self) -> Result<(), EngineError> {
        validate_schema(&self.schema, ENGINE_SETTINGS_SCHEMA_V1)
            .map_err(|err| EngineError::InvalidConfig(err.to_string()))?;
        if self.host != DEFAULT_HOST {
            return Err(EngineError::InvalidConfig(format!(
                "engine settings host must be 127.0.0.1, got '{}'",
                self.host
            )));
        }
        if self.port == 0 {
            return Err(EngineError::InvalidConfig(
                "engine settings port must be greater than 0".to_owned(),
            ));
        }
        if self.max_restart_attempts > MAX_RESTART_ATTEMPTS {
            return Err(EngineError::InvalidConfig(format!(
                "max_restart_attempts must be <= {MAX_RESTART_ATTEMPTS}, got {}",
                self.max_restart_attempts
            )));
        }
        if let Some(secs) = self.idle_timeout_secs
            && !(1..=MAX_IDLE_TIMEOUT_SECS).contains(&secs)
        {
            return Err(EngineError::InvalidConfig(format!(
                "idle_timeout_secs must be within 1..={MAX_IDLE_TIMEOUT_SECS}, got {secs}"
            )));
        }
        if let Some(custom) = &self.custom_binary_path {
            validate_local_path(custom)?;
        }
        if let Some(model) = &self.last_model_path {
            validate_local_path(model)?;
        }
        if self.model_folders.len() > MAX_MODEL_FOLDERS {
            return Err(EngineError::InvalidConfig(format!(
                "model_folders exceeds maximum limit of {MAX_MODEL_FOLDERS} entries"
            )));
        }
        for folder in &self.model_folders {
            let raw = folder.to_string_lossy();
            if raw.len() > MAX_MODEL_PATH_LEN {
                return Err(EngineError::InvalidConfig(format!(
                    "model folder path exceeds maximum length of {MAX_MODEL_PATH_LEN} bytes"
                )));
            }
            validate_local_path(folder)?;
        }
        if self.web_panel_port == Some(0) {
            return Err(EngineError::InvalidConfig(
                "web_panel_port must be greater than 0 when specified (use null for automatic port)"
                    .to_owned(),
            ));
        }
        if self.ollama_port == 0 {
            return Err(EngineError::InvalidConfig(
                "ollama_port must be greater than 0".to_owned(),
            ));
        }
        if let Some(ollama_bin) = &self.ollama_binary_path {
            validate_local_path(ollama_bin)?;
        }
        if let Some(ollama_model) = &self.ollama_model
            && !ollama_model.trim().is_empty()
        {
            validate_ollama_model_name(ollama_model)?;
        }
        Ok(())
    }
}

/// Loads and validates persisted [`EngineSettings`], returning defaults if not yet saved.
pub fn load_settings(paths: &SpeediaPaths) -> Result<EngineSettings, EngineError> {
    let path = paths.engine_settings_path();
    if !path.is_file() {
        return Ok(EngineSettings::default());
    }
    let content = read_bounded_utf8_file(&path, MAX_ENGINE_SETTINGS_BYTES).map_err(|err| {
        EngineError::Runtime(format!(
            "failed to read engine settings '{}': {err}",
            path.display()
        ))
    })?;
    let settings: EngineSettings = serde_json::from_str(&content).map_err(|err| {
        EngineError::Runtime(format!(
            "failed to parse engine settings '{}': {err}",
            path.display()
        ))
    })?;
    settings.validate()?;
    Ok(settings)
}

/// Loads [`EngineSettings`], preserving newer-schema files untouched (D18), backing up
/// older-schema files to `.vN.bak`, or quarantining corrupt `engine.json` to `engine.json.corrupt.*.bak`
/// with a visible warning message instead of silently discarding user preferences.
pub fn load_settings_or_quarantine(paths: &SpeediaPaths) -> (EngineSettings, Option<String>) {
    let path = paths.engine_settings_path();
    match inspect_state_file_schema(&path, MAX_ENGINE_SETTINGS_BYTES, "engine_settings", 1, None) {
        StateFileSchemaStatus::Newer { found_schema, .. } => {
            let warning =
                format_newer_schema_notice("engine.json", &found_schema, ENGINE_SETTINGS_SCHEMA_V1);
            tracing::warn!("{warning}");
            (EngineSettings::default(), Some(warning))
        }
        StateFileSchemaStatus::Older {
            found_schema,
            found_version,
            ..
        } => {
            let warning = match backup_legacy_schema_file(&path, found_version) {
                Some(bak) => format!(
                    "engine.json uses legacy schema '{found_schema}'; backed up legacy file to '{}' and restored defaults.",
                    bak.display()
                ),
                None => format!(
                    "engine.json uses legacy schema '{found_schema}'; using default engine settings."
                ),
            };
            tracing::warn!("{warning}");
            (EngineSettings::default(), Some(warning))
        }
        StateFileSchemaStatus::Missing
        | StateFileSchemaStatus::Current
        | StateFileSchemaStatus::CorruptOrInvalid => match load_settings(paths) {
            Ok(settings) => (settings, None),
            Err(err) => {
                let warning = match quarantine_corrupt_file(&path) {
                    Some(bak) => format!(
                        "engine.json was unreadable or invalid ({err}); backed up to '{}' and restored defaults.",
                        bak.display()
                    ),
                    None => format!(
                        "engine.json was unreadable or invalid ({err}); using default engine settings."
                    ),
                };
                tracing::warn!("{warning}");
                (EngineSettings::default(), Some(warning))
            }
        },
    }
}

/// Validates and atomically saves [`EngineSettings`] to `<config_dir>/engine.json`,
/// refusing to overwrite newer-schema files (D18).
pub fn save_settings(paths: &SpeediaPaths, settings: &EngineSettings) -> Result<(), EngineError> {
    settings.validate()?;
    paths.ensure_dirs()?;
    let path = paths.engine_settings_path();
    if let Err(err) = ensure_writable_schema(&path, MAX_ENGINE_SETTINGS_BYTES, "engine_settings", 1)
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
    let json = serde_json::to_string_pretty(settings)
        .map_err(|err| EngineError::Runtime(format!("failed to serialize settings: {err}")))?;
    write_atomic_unique(&path, json.as_bytes()).map_err(|err| {
        EngineError::Runtime(format!(
            "failed to write engine settings '{}': {err}",
            path.display()
        ))
    })
}

/// Expected `llama-server` executable filename on the current platform.
pub fn server_exe_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "llama-server.exe"
    } else {
        "llama-server"
    }
}

/// Validates that a user-supplied filesystem path is strictly local (no UNC/network shares,
/// Windows device namespace paths, or control characters).
pub fn validate_local_path(path: &Path) -> Result<(), EngineError> {
    let raw = path.to_string_lossy();
    if raw.trim().is_empty() {
        return Err(EngineError::InvalidConfig(
            "path must not be empty".to_owned(),
        ));
    }
    if raw.chars().any(char::is_control) {
        return Err(EngineError::InvalidConfig(
            "path must not contain control characters".to_owned(),
        ));
    }
    if raw.as_ref() != raw.trim() {
        return Err(EngineError::InvalidConfig(
            "path must not have leading or trailing whitespace".to_owned(),
        ));
    }
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && matches!(bytes[0], b'\\' | b'/') && matches!(bytes[1], b'\\' | b'/') {
        return Err(EngineError::InvalidConfig(format!(
            "network (UNC) or Windows device paths are not allowed: '{raw}'"
        )));
    }
    for component in Path::new(raw.as_ref()).components() {
        if let Component::Prefix(prefix) = component {
            match prefix.kind() {
                Prefix::UNC(_, _) | Prefix::VerbatimUNC(_, _) | Prefix::DeviceNS(_) => {
                    return Err(EngineError::InvalidConfig(format!(
                        "network (UNC) or Windows device paths are not allowed: '{raw}'"
                    )));
                }
                _ => {}
            }
        }
    }
    Ok(())
}

/// Returns `true` if `path`'s filename matches `expected_name` (case-insensitive on Windows).
pub(crate) fn matches_exe_name(path: &Path, expected_name: &str) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if cfg!(target_os = "windows") {
        name.eq_ignore_ascii_case(expected_name)
    } else {
        name == expected_name
    }
}

/// Resolves a user-supplied local file or directory path to a `llama-server` executable if valid.
///
/// Rejects UNC/device paths and arbitrary executables whose filename is not `llama-server(.exe)`.
pub fn resolve_server_binary(path: &Path) -> Option<PathBuf> {
    if validate_local_path(path).is_err() {
        return None;
    }
    let exe_name = server_exe_name();
    if path.is_file() {
        if !matches_exe_name(path, exe_name) {
            return None;
        }
        let canon = std::fs::canonicalize(path).ok()?;
        let normalized = crate::ollama::normalize_canonical_local_path(canon).ok()?;
        return matches_exe_name(&normalized, exe_name).then_some(normalized);
    }
    if path.is_dir() {
        let direct = path.join(exe_name);
        if direct.is_file() {
            return Some(direct);
        }
        let in_bin = path.join("build").join("bin").join(exe_name);
        if in_bin.is_file() {
            return Some(in_bin);
        }
    }
    None
}

/// Splits a `PATH` environment value and retains only non-empty, absolute directory entries.
///
/// Prevents empty (`::` / `;;`) or relative (`.`, `./bin`) entries from resolving executables
/// inside the process's current working directory (CWE-426 / SPD-03).
pub(crate) fn iter_absolute_path_dirs(path_var: &std::ffi::OsStr) -> Vec<PathBuf> {
    std::env::split_paths(path_var)
        .filter(|dir| !dir.as_os_str().is_empty() && dir.is_absolute())
        .collect()
}

/// Discovers all available `llama-server` installations:
/// (a) user-specified path, (b) SpeedIA-managed downloads, and (c) system `PATH`.
pub fn discover_engines(paths: &SpeediaPaths, settings: &EngineSettings) -> Vec<DiscoveredEngine> {
    let mut engines = Vec::new();
    let mut seen_paths = BTreeSet::new();

    if let Some(custom_path) = &settings.custom_binary_path
        && let Some(resolved) = resolve_server_binary(custom_path)
    {
        let canonical = std::fs::canonicalize(&resolved).unwrap_or_else(|_| resolved.clone());
        if seen_paths.insert(canonical) {
            let accepted = verify_engine_execution_allowed(paths, &resolved).is_ok();
            engines.push(DiscoveredEngine {
                id: "custom:user".to_owned(),
                label: format!("Custom ({})", resolved.display()),
                source: EngineSource::UserPath,
                binary_path: resolved,
                tag: None,
                backend: None,
                asset_name: None,
                sha256: None,
                companion_asset_name: None,
                companion_sha256: None,
                accepted,
            });
        }
    }

    if let Ok(manifest) = load_installed_manifest(paths) {
        for entry in manifest.entries.into_iter().rev() {
            if !entry.binary_path.is_file() {
                continue;
            }
            let canonical = std::fs::canonicalize(&entry.binary_path)
                .unwrap_or_else(|_| entry.binary_path.clone());
            if seen_paths.insert(canonical) {
                engines.push(DiscoveredEngine {
                    id: entry.id,
                    label: format!("llama.cpp {} ({})", entry.tag, entry.backend_detail),
                    source: EngineSource::ManagedDownload,
                    binary_path: entry.binary_path,
                    tag: Some(entry.tag),
                    backend: Some(entry.backend_detail),
                    asset_name: Some(entry.asset_name),
                    sha256: Some(entry.sha256),
                    companion_asset_name: entry.companion_asset_name,
                    companion_sha256: entry.companion_sha256,
                    accepted: entry.accepted_by_user,
                });
            }
        }
    }

    let server_name = if cfg!(target_os = "windows") {
        "llama-server.exe"
    } else {
        "llama-server"
    };
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in iter_absolute_path_dirs(&path_var) {
            let candidate = dir.join(server_name);
            if candidate.is_file() {
                let canonical =
                    std::fs::canonicalize(&candidate).unwrap_or_else(|_| candidate.clone());
                if seen_paths.insert(canonical) {
                    let accepted = verify_engine_execution_allowed(paths, &candidate).is_ok();
                    engines.push(DiscoveredEngine {
                        id: format!("path:{}", candidate.display()),
                        label: format!("System PATH ({})", candidate.display()),
                        source: EngineSource::SystemPath,
                        binary_path: candidate,
                        tag: None,
                        backend: None,
                        asset_name: None,
                        sha256: None,
                        companion_asset_name: None,
                        companion_sha256: None,
                        accepted,
                    });
                }
            }
        }
    }

    engines
}

/// Selects the active server binary from an explicit path, persisted selection, or first accepted discovery.
pub fn resolve_active_server_binary(
    paths: &SpeediaPaths,
    explicit: Option<&Path>,
) -> Result<PathBuf, EngineError> {
    if let Some(path) = explicit {
        let resolved = resolve_server_binary(path).ok_or_else(|| EngineError::NotFound {
            engine: path.display().to_string(),
        })?;
        verify_engine_execution_allowed(paths, &resolved)?;
        return Ok(resolved);
    }

    let (settings, _) = load_settings_or_quarantine(paths);
    let engines = discover_engines(paths, &settings);

    if let Some(selected_id) = &settings.selected_engine_id
        && let Some(found) = engines.iter().find(|e| &e.id == selected_id)
    {
        if !found.accepted {
            return Err(EngineError::NotAccepted {
                path: found.binary_path.display().to_string(),
            });
        }
        verify_engine_execution_allowed(paths, &found.binary_path)?;
        return Ok(found.binary_path.clone());
    }

    if let Some(accepted) = engines.iter().find(|e| e.accepted) {
        verify_engine_execution_allowed(paths, &accepted.binary_path)?;
        return Ok(accepted.binary_path.clone());
    }

    if let Some(unaccepted) = engines.first() {
        return Err(EngineError::NotAccepted {
            path: unaccepted.binary_path.display().to_string(),
        });
    }

    Err(EngineError::NotFound {
        engine: "llama-server".to_owned(),
    })
}

/// Ensures no downloaded binary is executed unless `accepted_by_user == true` in the manifest.
///
/// Strictly **fail-closed**: any binary residing under `paths.engines_dir` is denied if
/// `installed_engines.json` is missing, unreadable, corrupt, or has no accepted entry
/// whose `install_dir` (or `binary_path`) covers the target executable.
pub fn verify_engine_execution_allowed(
    paths: &SpeediaPaths,
    binary_path: &Path,
) -> Result<(), EngineError> {
    let _ = verify_engine_execution_allowed_canonical(paths, binary_path, None)?;
    Ok(())
}

fn verify_engine_execution_allowed_canonical(
    paths: &SpeediaPaths,
    binary_path: &Path,
    expected_exe: Option<&str>,
) -> Result<PathBuf, EngineError> {
    validate_local_path(binary_path)?;
    if !binary_path.is_file() {
        return Err(EngineError::NotFound {
            engine: binary_path.display().to_string(),
        });
    }

    let raw_canon = std::fs::canonicalize(binary_path).map_err(|_| EngineError::NotAccepted {
        path: binary_path.display().to_string(),
    })?;
    let target_canon = crate::ollama::normalize_canonical_local_path(raw_canon.clone())?;
    if let Some(expected) = expected_exe
        && !matches_exe_name(&target_canon, expected)
    {
        return Err(EngineError::InvalidConfig(format!(
            "executable '{}' resolves to '{}', expected '{expected}'",
            binary_path.display(),
            target_canon.display()
        )));
    }

    let engines_dir_canon = std::fs::canonicalize(&paths.engines_dir).ok();
    let is_under_engines_dir = engines_dir_canon
        .as_ref()
        .is_some_and(|dir| raw_canon.starts_with(dir))
        || binary_path.starts_with(&paths.engines_dir);

    let manifest_res = load_installed_manifest(paths);

    if is_under_engines_dir {
        let manifest = manifest_res.map_err(|_| EngineError::NotAccepted {
            path: binary_path.display().to_string(),
        })?;

        let approved = manifest.entries.iter().any(|entry| {
            if !entry.accepted_by_user {
                return false;
            }
            let dir_matches = std::fs::canonicalize(&entry.install_dir)
                .ok()
                .is_some_and(|dir| raw_canon.starts_with(&dir));
            let bin_matches = std::fs::canonicalize(&entry.binary_path)
                .ok()
                .is_some_and(|bin| bin == raw_canon);
            dir_matches || bin_matches
        });

        if !approved {
            return Err(EngineError::NotAccepted {
                path: binary_path.display().to_string(),
            });
        }
        return Ok(target_canon);
    }

    // Outside `engines_dir`, still reject if the manifest explicitly lists this path as unaccepted.
    if let Ok(manifest) = manifest_res {
        for entry in &manifest.entries {
            if entry.accepted_by_user {
                continue;
            }
            let dir_matches = std::fs::canonicalize(&entry.install_dir)
                .ok()
                .is_some_and(|dir| raw_canon.starts_with(&dir));
            let bin_matches = std::fs::canonicalize(&entry.binary_path)
                .ok()
                .is_some_and(|bin| bin == raw_canon);
            if dir_matches || bin_matches {
                return Err(EngineError::NotAccepted {
                    path: binary_path.display().to_string(),
                });
            }
        }
    }

    Ok(target_canon)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::download::{
        EngineBackend, InstalledEngineEntry, InstalledEngineManifest, save_installed_manifest,
    };

    #[test]
    fn unaccepted_managed_binary_is_blocked_from_execution() {
        let root =
            std::env::temp_dir().join(format!("speedia_discovery_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        paths.ensure_dirs().expect("ensure dirs");

        let bin = paths.engines_dir.join("llama-server.exe");
        std::fs::write(&bin, b"dummy").expect("write dummy");

        let manifest = InstalledEngineManifest {
            schema: crate::download::INSTALLED_ENGINES_SCHEMA_V1.to_owned(),
            entries: vec![InstalledEngineEntry {
                id: "managed:test".to_owned(),
                tag: "b13090".to_owned(),
                backend: EngineBackend::Cpu,
                backend_detail: "cpu".to_owned(),
                asset_name: "test.zip".to_owned(),
                install_dir: paths.engines_dir.clone(),
                binary_path: bin.clone(),
                sha256: "0".repeat(64),
                sha256_verified: true,
                companion_asset_name: None,
                companion_sha256: None,
                size_bytes: 5,
                accepted_by_user: false,
                installed_at_unix: 1,
            }],
        };
        save_installed_manifest(&paths, &manifest).expect("save manifest");

        assert!(matches!(
            verify_engine_execution_allowed(&paths, &bin),
            Err(EngineError::NotAccepted { .. })
        ));

        crate::download::accept_installed_engine(&paths, "managed:test").expect("accept");
        assert!(verify_engine_execution_allowed(&paths, &bin).is_ok());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn loads_legacy_stage2_engine_settings_with_stage3_defaults() {
        let legacy_json = r#"{
            "schema": "speedia.engine_settings.v1",
            "custom_binary_path": null,
            "selected_engine_id": "managed:b13091-vulkan",
            "host": "127.0.0.1",
            "port": 8080,
            "idle_timeout_secs": null,
            "auto_restart": false,
            "max_restart_attempts": 2
        }"#;
        let parsed: EngineSettings = serde_json::from_str(legacy_json).expect("parse legacy json");
        assert!(parsed.switch_power_plan);
        assert_eq!(parsed.process_priority, default_process_priority());
        assert!(!parsed.system_dry_run);
        assert!(parsed.last_model_path.is_none());
    }

    #[test]
    fn resolve_server_binary_rejects_arbitrary_executables_and_unc_paths() {
        let root = std::env::temp_dir().join(format!("speedia_h2_02_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create temp");

        let evil = root.join("calc.exe");
        std::fs::write(&evil, b"not-llama").expect("write evil");
        assert!(
            resolve_server_binary(&evil).is_none(),
            "arbitrary executable must be rejected"
        );

        let valid_name = if cfg!(target_os = "windows") {
            "llama-server.exe"
        } else {
            "llama-server"
        };
        let valid = root.join(valid_name);
        std::fs::write(&valid, b"ok").expect("write valid");
        let resolved = resolve_server_binary(&valid).expect("valid server resolves");
        assert_eq!(
            std::fs::canonicalize(&resolved).expect("canon resolved"),
            std::fs::canonicalize(&valid).expect("canon valid")
        );

        assert!(resolve_server_binary(Path::new(r"\\attacker\share\llama-server.exe")).is_none());
        assert!(validate_local_path(Path::new(r"\\attacker\share\model.gguf")).is_err());
        assert!(validate_local_path(Path::new("//attacker/share/model.gguf")).is_err());
        assert!(validate_local_path(Path::new(r"\\.\PhysicalDrive0")).is_err());
        assert!(validate_local_path(Path::new(r"\\?\UNC\attacker\share\file.gguf")).is_err());
        assert!(validate_local_path(&valid).is_ok());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn managed_binary_verification_is_fail_closed_and_blocks_custom_path_bypass() {
        let root =
            std::env::temp_dir().join(format!("speedia_h02_failclosed_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        paths.ensure_dirs().expect("ensure dirs");

        let install_dir = paths.engines_dir.join("llama.cpp").join("b13090-cpu");
        std::fs::create_dir_all(&install_dir).expect("create install dir");
        let bin = install_dir.join(server_exe_name());
        std::fs::write(&bin, b"dummy").expect("write dummy server");

        // 1. Binary inside engines_dir with NO manifest on disk -> MUST be blocked (fail-closed).
        assert!(
            matches!(
                verify_engine_execution_allowed(&paths, &bin),
                Err(EngineError::NotAccepted { .. })
            ),
            "unregistered binary inside engines_dir must be denied"
        );

        // 2. Corrupt installed_engines.json -> MUST be blocked (fail-closed, never fail-open).
        std::fs::write(paths.installed_manifest_path(), b"{corrupt json").expect("write corrupt");
        assert!(
            matches!(
                verify_engine_execution_allowed(&paths, &bin),
                Err(EngineError::NotAccepted { .. })
            ),
            "corrupt manifest must fail closed for binaries inside engines_dir"
        );

        // 3. Valid manifest with accepted_by_user = false -> custom_binary_path pointing at it
        // must NOT be marked accepted: true in discover_engines.
        let manifest = InstalledEngineManifest {
            schema: crate::download::INSTALLED_ENGINES_SCHEMA_V1.to_owned(),
            entries: vec![InstalledEngineEntry {
                id: "managed:b13090-cpu".to_owned(),
                tag: "b13090".to_owned(),
                backend: EngineBackend::Cpu,
                backend_detail: "cpu".to_owned(),
                asset_name: "test.zip".to_owned(),
                install_dir: install_dir.clone(),
                binary_path: bin.clone(),
                sha256: "0".repeat(64),
                sha256_verified: true,
                companion_asset_name: None,
                companion_sha256: None,
                size_bytes: 5,
                accepted_by_user: false,
                installed_at_unix: 1,
            }],
        };
        save_installed_manifest(&paths, &manifest).expect("save manifest");

        let settings = EngineSettings {
            custom_binary_path: Some(bin.clone()),
            selected_engine_id: Some("custom:user".to_owned()),
            ..EngineSettings::default()
        };
        let discovered = discover_engines(&paths, &settings);
        assert!(
            discovered.iter().all(|e| !e.accepted),
            "custom_binary_path pointing to unaccepted managed binary must not be marked accepted"
        );

        // 4. EngineManager::probe_cached must also reject unaccepted binary.
        let manager = crate::manager::EngineManager::new(paths.clone());
        assert!(matches!(
            manager.probe_cached(&bin),
            Err(EngineError::NotAccepted { .. })
        ));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn load_settings_validates_schema_host_port_and_size() {
        let root = std::env::temp_dir().join(format!("speedia_h3_08_set_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        paths.ensure_dirs().expect("ensure dirs");

        // Non-127.0.0.1 host must be rejected.
        let bad_host = r#"{
            "schema": "speedia.engine_settings.v1",
            "custom_binary_path": null,
            "selected_engine_id": null,
            "host": "0.0.0.0",
            "port": 8080,
            "idle_timeout_secs": null,
            "auto_restart": false,
            "max_restart_attempts": 2
        }"#;
        std::fs::write(paths.engine_settings_path(), bad_host).expect("write bad host");
        assert!(
            load_settings(&paths).is_err(),
            "engine.json with host 0.0.0.0 must be rejected"
        );

        // Port 0 must be rejected.
        let bad_port = bad_host
            .replace("0.0.0.0", "127.0.0.1")
            .replace("8080", "0");
        std::fs::write(paths.engine_settings_path(), bad_port).expect("write bad port");
        assert!(
            load_settings(&paths).is_err(),
            "engine.json with port 0 must be rejected"
        );

        // Wrong schema `speedia.engine_config.v1` must be rejected.
        let bad_schema = bad_host
            .replace("0.0.0.0", "127.0.0.1")
            .replace("speedia.engine_settings.v1", "speedia.engine_config.v1");
        std::fs::write(paths.engine_settings_path(), bad_schema).expect("write bad schema");
        assert!(
            load_settings(&paths).is_err(),
            "engine.json with engine_config schema must be rejected"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn save_settings_is_atomic_under_concurrent_writes_and_reads() {
        let root = std::env::temp_dir().join(format!("speedia_h3_09_set_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        paths.ensure_dirs().expect("ensure dirs");

        let init = EngineSettings::default();
        save_settings(&paths, &init).expect("initial save");

        let mut handles = Vec::new();
        for tid in 0..4_u16 {
            let p = paths.clone();
            handles.push(std::thread::spawn(move || {
                for iter in 0..25_u16 {
                    let s = EngineSettings {
                        port: 8000 + tid * 100 + iter,
                        ..EngineSettings::default()
                    };
                    save_settings(&p, &s)?;
                    let loaded = load_settings(&p)?;
                    assert_eq!(loaded.host, "127.0.0.1");
                    assert!(loaded.port >= 8000);
                }
                Ok::<(), EngineError>(())
            }));
        }

        for handle in handles {
            handle
                .join()
                .expect("worker thread panicked")
                .expect("atomic save_settings/load_settings must not fail or truncate");
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn e6_01_newer_schema_engine_settings_stays_untouched_legacy_backed_up_and_corrupt_quarantined()
    {
        let root =
            std::env::temp_dir().join(format!("speedia_e6_01_settings_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        paths.ensure_dirs().expect("ensure dirs");

        // 1. Newer schema (v99) stays byte-for-byte intact on load and save_settings.
        let settings_path = paths.engine_settings_path();
        let v99_bytes = br#"{"schema":"speedia.engine_settings.v99","future_setting":"enabled"}"#;
        std::fs::write(&settings_path, v99_bytes).expect("write v99 settings");
        let (loaded, warn) = load_settings_or_quarantine(&paths);
        assert_eq!(loaded, EngineSettings::default());
        let warn_msg = warn.expect("expected newer-schema warning");
        assert!(
            warn_msg.contains("newer version") && warn_msg.contains("speedia.engine_settings.v99"),
            "unexpected warning: {warn_msg}"
        );
        assert_eq!(
            std::fs::read(&settings_path).expect("v99 must remain on disk"),
            v99_bytes
        );
        assert!(matches!(
            save_settings(&paths, &loaded),
            Err(EngineError::NewerSchema { .. })
        ));
        assert_eq!(
            std::fs::read(&settings_path).expect("v99 must remain after save attempt"),
            v99_bytes
        );

        // 2. Older schema (v0) preserved as engine.json.v0.bak.
        let v0_bytes = br#"{"schema":"speedia.engine_settings.v0","port":9999}"#;
        std::fs::write(&settings_path, v0_bytes).expect("write v0 settings");
        let (_, v0_warn) = load_settings_or_quarantine(&paths);
        assert!(v0_warn.is_some());
        let v0_bak = paths.config_dir.join("engine.json.v0.bak");
        assert!(v0_bak.is_file());
        assert_eq!(std::fs::read(&v0_bak).expect("read v0 bak"), v0_bytes);

        // 3. Invalid JSON quarantined to engine.json.corrupt.*.bak.
        std::fs::write(&settings_path, "{broken settings").expect("write bad settings");
        let (_, bad_warn) = load_settings_or_quarantine(&paths);
        assert!(bad_warn.is_some());
        assert!(!settings_path.exists());
        let files: Vec<String> = std::fs::read_dir(&paths.config_dir)
            .expect("read config dir")
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            files
                .iter()
                .any(|n| n.starts_with("engine.json.corrupt.") && n.ends_with(".bak")),
            "expected corrupt quarantine backup: {files:?}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn web_panel_settings_default_disabled_and_reject_zero_fixed_port() {
        let defaults = EngineSettings::default();
        assert!(!defaults.web_panel_enabled);
        assert_eq!(defaults.web_panel_port, None);
        assert!(!defaults.onboarding_completed);
        assert!(defaults.validate().is_ok());

        let with_port = EngineSettings {
            web_panel_enabled: true,
            web_panel_port: Some(18443),
            onboarding_completed: true,
            ..EngineSettings::default()
        };
        assert!(with_port.validate().is_ok());

        let bad_port = EngineSettings {
            web_panel_port: Some(0),
            ..EngineSettings::default()
        };
        assert!(bad_port.validate().is_err());

        // Legacy engine.json without Stage 7 fields deserializes safely with defaults.
        let legacy_json = r#"{
            "schema": "speedia.engine_settings.v1",
            "custom_binary_path": null,
            "selected_engine_id": null,
            "host": "127.0.0.1",
            "port": 8080,
            "idle_timeout_secs": null,
            "auto_restart": false,
            "max_restart_attempts": 2
        }"#;
        let parsed: EngineSettings =
            serde_json::from_str(legacy_json).expect("legacy engine.json must deserialize");
        assert!(!parsed.web_panel_enabled);
        assert_eq!(parsed.web_panel_port, None);
        assert!(!parsed.onboarding_completed);
        assert!(parsed.require_api_key);
        assert!(!parsed.allow_local_router_bridge);
    }

    #[test]
    fn validate_local_path_rejects_leading_whitespace_and_mixed_unc_slashes() {
        for bad in [
            r" \/host\share\model.gguf",
            r"/\host/share/model.gguf",
            r"\/host\share\model.gguf",
            r" C:\models\m.gguf",
            r"C:\models\m.gguf ",
        ] {
            assert!(
                validate_local_path(Path::new(bad)).is_err(),
                "expected rejection for '{bad}'"
            );
        }
    }

    #[test]
    fn iter_absolute_path_dirs_filters_empty_and_relative_entries() {
        let abs_a = if cfg!(target_os = "windows") {
            PathBuf::from(r"C:\Tools\bin")
        } else {
            PathBuf::from("/usr/local/bin")
        };
        let abs_b = if cfg!(target_os = "windows") {
            PathBuf::from(r"D:\Apps")
        } else {
            PathBuf::from("/opt/bin")
        };
        let joined = std::env::join_paths([
            PathBuf::from(""),
            PathBuf::from("."),
            PathBuf::from("./sub"),
            abs_a.clone(),
            PathBuf::from(""),
            abs_b.clone(),
            PathBuf::from("relative/dir"),
        ])
        .expect("join paths");
        let filtered = iter_absolute_path_dirs(&joined);
        assert_eq!(filtered, vec![abs_a, abs_b]);
    }
}
