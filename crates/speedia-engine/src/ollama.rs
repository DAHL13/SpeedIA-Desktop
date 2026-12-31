//! Ollama engine adapter behind the [`Engine`] trait, configured via verified `OLLAMA_*`
//! environment variables on strict loopback `127.0.0.1:<port>` (Stage 8, Decision D3).
//!
//! Environment variables verified directly against `ollama serve --help` (Ollama v0.33.2):
//! - `OLLAMA_HOST`: IP address and port (`127.0.0.1:<port>`, strictly loopback)
//! - `OLLAMA_CONTEXT_LENGTH`: default context length in tokens
//! - `OLLAMA_FLASH_ATTENTION`: enable/disable Flash Attention (`1` / `0`)
//! - `OLLAMA_KV_CACHE_TYPE`: K/V cache quantization (`f16`, `q8_0`, `q4_0`)
//! - `OLLAMA_KEEP_ALIVE`: duration models stay loaded in memory (e.g. `300s`)
//! - `OLLAMA_NUM_PARALLEL`: maximum concurrent requests (`1`)
//! - `OLLAMA_MAX_LOADED_MODELS`: maximum loaded models per GPU (`1`)
//! - `OLLAMA_NO_CLOUD`: disable Ollama cloud features (`1`)

use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use speedia_core::engine_config::{
    EngineConfig, FlashAttnMode, OmittedFlagReasonCode, OmittedFlagWarning, format_command_line,
};
use speedia_core::planner::{KvCacheType, SizeFitEstimate};

use crate::EngineError;
use crate::discovery::{matches_exe_name, validate_local_path};
use crate::manager::{EngineManager, HealthCheckResult, LifecycleOptions};
use crate::paths::SpeediaPaths;
use crate::probe::{DEFAULT_PROBE_TIMEOUT, run_probe_command};
use crate::traits::{
    DEFAULT_HOST, Engine, EngineCapabilities, EngineKind, EngineLaunchRequest, EngineStatus,
};

/// Standard default loopback TCP port used by `ollama serve`.
pub const DEFAULT_OLLAMA_PORT: u16 = 11434;

/// Maximum response body accepted from local Ollama HTTP API calls (2 MiB).
pub const MAX_OLLAMA_API_BYTES: usize = 2 * 1024 * 1024;

/// Maximum local manifest files scanned when discovering installed Ollama models offline.
const MAX_LOCAL_MANIFEST_SCAN: usize = 512;

/// Maximum total directory/file entries visited across all 4 manifest levels (H5-06).
const MAX_LOCAL_MANIFEST_ENTRIES: usize = 2048;

/// Maximum byte length accepted for an Ollama model tag (e.g. `llama3.2:latest`).
pub const MAX_OLLAMA_MODEL_NAME_LEN: usize = 256;

/// Maximum number of model entries parsed from `/api/tags` or `/api/ps`.
const MAX_OLLAMA_API_MODELS: usize = 512;

/// Maximum byte length accepted for metadata string fields returned by `/api/tags`.
const MAX_OLLAMA_FIELD_LEN: usize = 128;

/// Maximum byte length of an HTTP error body echoed into `EngineError::Runtime`.
const MAX_OLLAMA_ERROR_BODY_BYTES: usize = 512;

fn sanitize_ollama_metadata_field(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let cleaned: String = trimmed.chars().filter(|c| !c.is_control()).collect();
    if cleaned.is_empty() {
        return None;
    }
    let mut end = cleaned.len().min(MAX_OLLAMA_FIELD_LEN);
    while end > 0 && !cleaned.is_char_boundary(end) {
        end -= 1;
    }
    Some(cleaned[..end].to_owned())
}

fn truncate_and_sanitize_error_body(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if cleaned.len() <= MAX_OLLAMA_ERROR_BODY_BYTES {
        return cleaned;
    }
    let mut end = MAX_OLLAMA_ERROR_BODY_BYTES;
    while end > 0 && !cleaned.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", cleaned[..end].trim_end())
}

/// Expected `ollama` executable filename on the current platform.
pub fn ollama_exe_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "ollama.exe"
    } else {
        "ollama"
    }
}

/// Validates an Ollama model identifier (e.g. `llama3.2:latest`, `qwen2.5:3b`, `user/model:q4_K_M`).
pub fn validate_ollama_model_name(name: &str) -> Result<(), EngineError> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_OLLAMA_MODEL_NAME_LEN {
        return Err(EngineError::InvalidConfig(format!(
            "Ollama model name must be 1..={MAX_OLLAMA_MODEL_NAME_LEN} characters"
        )));
    }
    if trimmed.starts_with('-')
        || trimmed.contains("..")
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(EngineError::InvalidConfig(format!(
            "invalid Ollama model name '{trimmed}'"
        )));
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '/' | '-' | '_' | '.' | '@'))
    {
        return Err(EngineError::InvalidConfig(format!(
            "Ollama model name '{trimmed}' contains unsupported characters"
        )));
    }
    Ok(())
}

/// Normalizes a canonicalized path so Windows `\\?\C:\...` verbatim disk prefixes pass local
/// path validation while `UNC`, `VerbatimUNC`, and `DeviceNS` targets are strictly rejected.
pub(crate) fn normalize_canonical_local_path(canonical: PathBuf) -> Result<PathBuf, EngineError> {
    use std::path::{Component, Prefix};

    let mut is_verbatim_disk = false;
    for component in canonical.components() {
        if let Component::Prefix(prefix) = component {
            match prefix.kind() {
                Prefix::VerbatimDisk(_) => {
                    is_verbatim_disk = true;
                }
                Prefix::UNC(_, _) | Prefix::VerbatimUNC(_, _) | Prefix::DeviceNS(_) => {
                    return Err(EngineError::InvalidConfig(format!(
                        "network (UNC) or Windows device paths are not allowed: '{}'",
                        canonical.display()
                    )));
                }
                _ => {}
            }
        }
    }

    let normalized = if is_verbatim_disk {
        let raw = canonical.to_string_lossy();
        match raw.strip_prefix(r"\\?\") {
            Some(stripped) => PathBuf::from(stripped),
            None => canonical,
        }
    } else {
        canonical
    };

    validate_local_path(&normalized)?;
    Ok(normalized)
}

/// Resolves a user-supplied local file or directory path to an `ollama(.exe)` binary if valid.
///
/// Canonicalizes the resolved target so symlinks pointing to UNC shares or unrelated executables
/// are rejected fail-closed (H5-05).
pub fn resolve_ollama_binary(path: &Path) -> Option<PathBuf> {
    if validate_local_path(path).is_err() {
        return None;
    }
    let exe_name = ollama_exe_name();
    let candidate = if path.is_file() {
        path.to_path_buf()
    } else if path.is_dir() {
        path.join(exe_name)
    } else {
        return None;
    };
    let canonical = std::fs::canonicalize(&candidate).ok()?;
    let normalized = normalize_canonical_local_path(canonical).ok()?;
    if !normalized.is_file() || !matches_exe_name(&normalized, exe_name) {
        return None;
    }
    Some(normalized)
}

/// Discovers an installed `ollama` executable from an optional custom path, `PATH`, or standard OS locations.
///
/// When `custom_path` is `Some`, discovery is fail-closed and never falls back to `PATH` or
/// standard install locations (H5-05).
pub fn discover_ollama_binary(custom_path: Option<&Path>) -> Option<PathBuf> {
    if let Some(custom) = custom_path {
        return resolve_ollama_binary(custom);
    }

    let exe_name = ollama_exe_name();
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in crate::discovery::iter_absolute_path_dirs(&path_var) {
            let candidate = dir.join(exe_name);
            if let Some(resolved) = resolve_ollama_binary(&candidate) {
                return Some(resolved);
            }
        }
    }

    standard_ollama_candidates()
        .into_iter()
        .find_map(|candidate| resolve_ollama_binary(&candidate))
}

fn standard_ollama_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    #[cfg(target_os = "windows")]
    {
        if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
            out.push(
                PathBuf::from(local_app_data)
                    .join("Programs")
                    .join("Ollama")
                    .join("ollama.exe"),
            );
        }
        out.push(PathBuf::from(r"C:\Program Files\Ollama\ollama.exe"));
    }
    #[cfg(target_os = "macos")]
    {
        out.push(PathBuf::from(
            "/Applications/Ollama.app/Contents/Resources/ollama",
        ));
        out.push(PathBuf::from("/opt/homebrew/bin/ollama"));
        out.push(PathBuf::from("/usr/local/bin/ollama"));
    }
    #[cfg(target_os = "linux")]
    {
        out.push(PathBuf::from("/usr/local/bin/ollama"));
        out.push(PathBuf::from("/usr/bin/ollama"));
        if let Some(home) = std::env::var_os("HOME") {
            out.push(PathBuf::from(home).join(".local/bin/ollama"));
        }
    }
    out
}

/// Per-request model runtime options supported by Ollama's `POST /api/generate` `options` payload.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OllamaModelOptions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub num_ctx: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub num_thread: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub num_gpu: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub num_batch: Option<u32>,
}

impl OllamaModelOptions {
    /// Returns `true` when no per-model request options are configured.
    pub fn is_empty(&self) -> bool {
        self.num_ctx.is_none()
            && self.num_thread.is_none()
            && self.num_gpu.is_none()
            && self.num_batch.is_none()
    }
}

/// Result of translating a SpeedIA [`EngineConfig`] into verified `OLLAMA_*` environment variables.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OllamaEnvBuildResult {
    pub env_vars: Vec<(String, String)>,
    pub args: Vec<String>,
    pub command_line: String,
    pub omitted_flags: Vec<OmittedFlagWarning>,
    pub model_name: Option<String>,
    pub request_options: OllamaModelOptions,
}

fn kv_cache_rank(kv: KvCacheType) -> u8 {
    match kv {
        KvCacheType::F16 => 3,
        KvCacheType::Q8_0 => 2,
        KvCacheType::Q4_0 => 1,
    }
}

use speedia_core::has_control_or_bidi;

/// Returns `true` for any inherited environment variable in the `OLLAMA_*` namespace
/// (case-insensitive) that must be stripped before spawning `ollama serve` (Decision D42).
pub fn should_strip_inherited_ollama_env(key: &std::ffi::OsStr) -> bool {
    key.to_string_lossy()
        .to_ascii_uppercase()
        .starts_with("OLLAMA_")
}

/// Validates an inherited `OLLAMA_MODELS` value (Decision D42).
///
/// Only non-empty UTF-8 local directory paths without control/BiDi characters, UNC/device prefixes,
/// or symlink targets are preserved.
pub fn sanitized_inherited_ollama_models_from_env(
    raw: Option<std::ffi::OsString>,
) -> Option<String> {
    let os_val = raw?;
    let val = os_val.to_str()?.trim();
    if val.is_empty() || has_control_or_bidi(val) {
        return None;
    }
    let path = Path::new(val);
    if validate_local_path(path).is_err() {
        return None;
    }
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return None;
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return None,
        Err(_) => return None,
    }
    Some(val.to_owned())
}

/// Reads and validates the current process's `OLLAMA_MODELS` environment variable (Decision D42).
pub fn sanitized_inherited_ollama_models() -> Option<String> {
    sanitized_inherited_ollama_models_from_env(std::env::var_os("OLLAMA_MODELS"))
}

/// Builds verified `OLLAMA_*` environment variables and transparent preview command from `config`.
///
/// Enforces strict loopback `127.0.0.1:<port>` (Decision D3), validates all catalog parameters
/// (H5-03 / H6-02), preserves only a validated local `OLLAMA_MODELS` path (Decision D42), and
/// reports `llama.cpp`-only flags in `omitted_flags` so command transparency remains accurate.
pub fn build_ollama_env(
    binary: &str,
    config: &EngineConfig,
    model_name: Option<&str>,
    idle_timeout_secs: Option<u64>,
) -> Result<OllamaEnvBuildResult, EngineError> {
    let binary = binary.trim();
    if binary.is_empty() {
        return Err(EngineError::InvalidConfig(
            "Ollama binary path must not be empty".to_owned(),
        ));
    }
    config
        .validate_parameters()
        .map_err(|err| EngineError::InvalidConfig(err.to_string()))?;
    if !config.model_path.is_empty() && has_control_or_bidi(&config.model_path) {
        return Err(EngineError::InvalidConfig(
            "model_path must not contain control or bidirectional override characters".to_owned(),
        ));
    }
    if config.host != DEFAULT_HOST {
        return Err(EngineError::InvalidConfig(format!(
            "Ollama host must be 127.0.0.1, got '{}'",
            config.host
        )));
    }
    if config.port == 0 {
        return Err(EngineError::InvalidConfig(
            "Ollama port must be greater than 0".to_owned(),
        ));
    }

    let normalized_model = match model_name.map(str::trim).filter(|s| !s.is_empty()) {
        Some(m) => {
            validate_ollama_model_name(m)?;
            Some(m.to_owned())
        }
        None => None,
    };

    let mut env_vars: Vec<(String, String)> = Vec::new();
    let mut omitted_flags: Vec<OmittedFlagWarning> = Vec::new();

    env_vars.push((
        "OLLAMA_HOST".to_owned(),
        format!("{DEFAULT_HOST}:{}", config.port),
    ));

    if let Some(ctx) = config.ctx_size {
        if ctx == 0 {
            return Err(EngineError::InvalidConfig(
                "ctx_size must be greater than 0".to_owned(),
            ));
        }
        env_vars.push(("OLLAMA_CONTEXT_LENGTH".to_owned(), ctx.to_string()));
    }

    match config.flash_attn {
        Some(FlashAttnMode::On) => {
            env_vars.push(("OLLAMA_FLASH_ATTENTION".to_owned(), "1".to_owned()));
        }
        Some(FlashAttnMode::Off) => {
            env_vars.push(("OLLAMA_FLASH_ATTENTION".to_owned(), "0".to_owned()));
        }
        Some(FlashAttnMode::Auto) | None => {}
    }

    let kv_type = match (config.cache_type_k, config.cache_type_v) {
        (Some(k), Some(v)) if k == v => Some(k),
        (Some(k), Some(v)) => {
            // Ollama exposes a single `OLLAMA_KV_CACHE_TYPE`; pick the higher-precision type
            // conservatively and notify the user transparently.
            let chosen = if kv_cache_rank(k) >= kv_cache_rank(v) {
                k
            } else {
                v
            };
            omitted_flags.push(OmittedFlagWarning {
                param: "cache_type_v".to_owned(),
                flag: "OLLAMA_KV_CACHE_TYPE".to_owned(),
                reason: format!(
                    "Ollama uses a single OLLAMA_KV_CACHE_TYPE for both K and V; using '{}' instead of mixed K='{}'/V='{}'.",
                    chosen.llama_flag_value(),
                    k.llama_flag_value(),
                    v.llama_flag_value(),
                ),
                reason_code: OmittedFlagReasonCode::NotSupportedByOllama,
            });
            Some(chosen)
        }
        (Some(k), None) => Some(k),
        (None, Some(v)) => Some(v),
        (None, None) => None,
    };
    if let Some(kv) = kv_type {
        env_vars.push((
            "OLLAMA_KV_CACHE_TYPE".to_owned(),
            kv.llama_flag_value().to_owned(),
        ));
    }

    if let Some(secs) = idle_timeout_secs {
        if secs == 0 {
            return Err(EngineError::InvalidConfig(
                "idle_timeout_secs must be greater than 0".to_owned(),
            ));
        }
        env_vars.push(("OLLAMA_KEEP_ALIVE".to_owned(), format!("{secs}s")));
    }

    // Align Ollama with SpeedIA's single-active-model, loopback-only CORS, & 100% local invariants.
    env_vars.push(("OLLAMA_NUM_PARALLEL".to_owned(), "1".to_owned()));
    env_vars.push(("OLLAMA_MAX_LOADED_MODELS".to_owned(), "1".to_owned()));
    env_vars.push(("OLLAMA_NO_CLOUD".to_owned(), "1".to_owned()));
    env_vars.push(("OLLAMA_ORIGINS".to_owned(), "http://127.0.0.1".to_owned()));

    // Preserve inherited OLLAMA_MODELS explicitly only if it is a valid local directory (Decision D42).
    if let Some(models_dir) = sanitized_inherited_ollama_models() {
        env_vars.push(("OLLAMA_MODELS".to_owned(), models_dir));
    }

    // Record llama.cpp-specific flags that Ollama does not expose via environment variables.
    if config.ubatch_size.is_some() {
        omitted_flags.push(OmittedFlagWarning {
            param: "ubatch_size".to_owned(),
            flag: "-ub".to_owned(),
            reason: "Not exposed as an Ollama environment variable.".to_owned(),
            reason_code: OmittedFlagReasonCode::NotSupportedByOllama,
        });
    }
    if config.no_mmap {
        omitted_flags.push(OmittedFlagWarning {
            param: "no_mmap".to_owned(),
            flag: "--no-mmap".to_owned(),
            reason: "Not exposed as an Ollama environment variable.".to_owned(),
            reason_code: OmittedFlagReasonCode::NotSupportedByOllama,
        });
    }
    if config.mlock {
        omitted_flags.push(OmittedFlagWarning {
            param: "mlock".to_owned(),
            flag: "--mlock".to_owned(),
            reason: "Not exposed as an Ollama environment variable.".to_owned(),
            reason_code: OmittedFlagReasonCode::NotSupportedByOllama,
        });
    }
    if config.no_op_offload {
        omitted_flags.push(OmittedFlagWarning {
            param: "no_op_offload".to_owned(),
            flag: "--no-op-offload".to_owned(),
            reason: "Not exposed as an Ollama environment variable.".to_owned(),
            reason_code: OmittedFlagReasonCode::NotSupportedByOllama,
        });
    }
    if config.cpu_moe {
        omitted_flags.push(OmittedFlagWarning {
            param: "cpu_moe".to_owned(),
            flag: "--cpu-moe".to_owned(),
            reason: "Not exposed as an Ollama environment variable.".to_owned(),
            reason_code: OmittedFlagReasonCode::NotSupportedByOllama,
        });
    }
    if config.n_cpu_moe.is_some() {
        omitted_flags.push(OmittedFlagWarning {
            param: "n_cpu_moe".to_owned(),
            flag: "--n-cpu-moe".to_owned(),
            reason: "Not exposed as an Ollama environment variable.".to_owned(),
            reason_code: OmittedFlagReasonCode::NotSupportedByOllama,
        });
    }
    if !config.override_tensors.is_empty() {
        omitted_flags.push(OmittedFlagWarning {
            param: "override_tensors".to_owned(),
            flag: "-ot".to_owned(),
            reason: "Not exposed as an Ollama environment variable.".to_owned(),
            reason_code: OmittedFlagReasonCode::NotSupportedByOllama,
        });
    }

    let request_options = OllamaModelOptions {
        num_ctx: config.ctx_size,
        num_thread: config.threads,
        num_gpu: config.gpu_layers,
        num_batch: config.batch_size,
    };

    let args = vec![binary.to_owned(), "serve".to_owned()];
    let command_line = format_ollama_command_preview(&args, &env_vars);

    Ok(OllamaEnvBuildResult {
        env_vars,
        args,
        command_line,
        omitted_flags,
        model_name: normalized_model,
        request_options,
    })
}

/// Formats `OLLAMA_*` environment variables followed by the `ollama serve` command cleanly.
pub fn format_ollama_command_preview(args: &[String], env_vars: &[(String, String)]) -> String {
    let mut parts: Vec<String> = env_vars.iter().map(|(k, v)| format!("{k}={v}")).collect();
    let cmd = format_command_line(args);
    if !cmd.is_empty() {
        parts.push(cmd);
    }
    parts.join(" ")
}

/// Origin of a discovered Ollama model entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OllamaModelSource {
    LiveApi,
    LocalManifest,
}

/// Metadata for a locally installed Ollama model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OllamaModelInfo {
    pub name: String,
    pub size_bytes: Option<u64>,
    pub parameter_size: Option<String>,
    pub quantization_level: Option<String>,
    pub family: Option<String>,
    pub modified_at: Option<String>,
    pub source: OllamaModelSource,
    #[serde(default)]
    pub size_fit_estimate: SizeFitEstimate,
}

/// Metadata for a currently loaded model reported by `GET /api/ps`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OllamaRunningModel {
    pub name: String,
    pub size_bytes: Option<u64>,
    pub size_vram_bytes: Option<u64>,
    pub context_length: Option<u32>,
}

/// Result of probing an installed `ollama` binary and local model catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OllamaProbeResult {
    pub binary_path: PathBuf,
    pub version: Option<String>,
    pub models: Vec<OllamaModelInfo>,
}

/// Parses an Ollama version string from CLI `--version` output or `/api/version` JSON.
///
/// Handles real-world outputs such as:
/// - `ollama version is 0.33.2`
/// - `Warning: client version is 0.33.2`
/// - `{"version":"0.33.2"}`
pub fn parse_ollama_version(output: &str) -> Option<String> {
    let trimmed = output.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('{')
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed)
        && let Some(ver) = val
            .get("version")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return Some(ver.to_owned());
    }

    for line in output.lines() {
        let lower = line.to_ascii_lowercase();
        for marker in ["version is ", "version: "] {
            if let Some(idx) = lower.find(marker) {
                let rest = line[idx + marker.len()..].trim();
                let token = rest
                    .split_whitespace()
                    .next()
                    .unwrap_or_default()
                    .trim_matches(|c: char| matches!(c, '"' | '\'' | ',' | ';'));
                if !token.is_empty() && token.chars().any(|c| c.is_ascii_digit()) {
                    return Some(token.to_owned());
                }
            }
        }
    }

    let first_tok = trimmed.split_whitespace().next().unwrap_or_default();
    if !first_tok.is_empty()
        && first_tok
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
        && first_tok.contains('.')
        && first_tok.chars().next().is_some_and(|c| c.is_ascii_digit())
    {
        return Some(first_tok.to_owned());
    }

    None
}

/// Parses `GET /api/tags` JSON response from Ollama into a sorted list of [`OllamaModelInfo`].
pub fn parse_ollama_tags_json(body: &str) -> Result<Vec<OllamaModelInfo>, EngineError> {
    let root: serde_json::Value = serde_json::from_str(body)
        .map_err(|err| EngineError::Runtime(format!("invalid Ollama /api/tags JSON: {err}")))?;
    let Some(models_arr) = root.get("models").and_then(serde_json::Value::as_array) else {
        return Ok(Vec::new());
    };

    let mut out = Vec::with_capacity(models_arr.len().min(MAX_OLLAMA_API_MODELS));
    for entry in models_arr.iter().take(MAX_OLLAMA_API_MODELS) {
        let Some(name) = entry
            .get("name")
            .or_else(|| entry.get("model"))
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| validate_ollama_model_name(s).is_ok())
        else {
            continue;
        };
        let details = entry.get("details");
        out.push(OllamaModelInfo {
            name: name.to_owned(),
            size_bytes: entry.get("size").and_then(serde_json::Value::as_u64),
            parameter_size: sanitize_ollama_metadata_field(
                details
                    .and_then(|d| d.get("parameter_size"))
                    .and_then(serde_json::Value::as_str),
            ),
            quantization_level: sanitize_ollama_metadata_field(
                details
                    .and_then(|d| d.get("quantization_level"))
                    .and_then(serde_json::Value::as_str),
            ),
            family: sanitize_ollama_metadata_field(
                details
                    .and_then(|d| d.get("family"))
                    .and_then(serde_json::Value::as_str),
            ),
            modified_at: sanitize_ollama_metadata_field(
                entry.get("modified_at").and_then(serde_json::Value::as_str),
            ),
            source: OllamaModelSource::LiveApi,
            size_fit_estimate: SizeFitEstimate::Unknown,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// Parses `GET /api/ps` JSON response from Ollama into [`OllamaRunningModel`] entries.
pub fn parse_ollama_ps_json(body: &str) -> Result<Vec<OllamaRunningModel>, EngineError> {
    let root: serde_json::Value = serde_json::from_str(body)
        .map_err(|err| EngineError::Runtime(format!("invalid Ollama /api/ps JSON: {err}")))?;
    let Some(models_arr) = root.get("models").and_then(serde_json::Value::as_array) else {
        return Ok(Vec::new());
    };

    let mut out = Vec::with_capacity(models_arr.len().min(MAX_OLLAMA_API_MODELS));
    for entry in models_arr.iter().take(MAX_OLLAMA_API_MODELS) {
        let Some(name) = entry
            .get("name")
            .or_else(|| entry.get("model"))
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| validate_ollama_model_name(s).is_ok())
        else {
            continue;
        };
        let context_length = entry
            .get("context_length")
            .and_then(serde_json::Value::as_u64)
            .and_then(|v| u32::try_from(v).ok());
        out.push(OllamaRunningModel {
            name: name.to_owned(),
            size_bytes: entry.get("size").and_then(serde_json::Value::as_u64),
            size_vram_bytes: entry.get("size_vram").and_then(serde_json::Value::as_u64),
            context_length,
        });
    }
    Ok(out)
}

/// Selects the OS-appropriate user home directory env var without letting `USERPROFILE`
/// shadow `HOME` on Unix hosts (H5-06).
pub fn select_home_dir_for_os(
    is_windows: bool,
    userprofile: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    let raw = if is_windows {
        userprofile.or(home)
    } else {
        home
    }?;
    (!raw.is_empty()).then(|| PathBuf::from(raw))
}

/// Resolves the default local Ollama models root (`OLLAMA_MODELS` env var or `~/.ollama/models`).
pub fn default_ollama_models_dir() -> Option<PathBuf> {
    if let Some(env_dir) = sanitized_inherited_ollama_models() {
        return Some(PathBuf::from(env_dir));
    }
    let home = select_home_dir_for_os(
        cfg!(target_os = "windows"),
        std::env::var_os("USERPROFILE"),
        std::env::var_os("HOME"),
    )?;
    let path = home.join(".ollama").join("models");
    let meta = std::fs::symlink_metadata(&path).ok()?;
    (validate_local_path(&path).is_ok() && !meta.file_type().is_symlink() && meta.is_dir())
        .then_some(path)
}

/// Formats an Ollama model tag from relative manifest path segments `[registry, namespace, model, tag]`.
pub fn format_manifest_model_name(
    registry: &str,
    namespace: &str,
    model: &str,
    tag: &str,
) -> Option<String> {
    if registry.is_empty() || namespace.is_empty() || model.is_empty() || tag.is_empty() {
        return None;
    }
    let name = if registry == "registry.ollama.ai" && namespace == "library" {
        format!("{model}:{tag}")
    } else if registry == "registry.ollama.ai" {
        format!("{namespace}/{model}:{tag}")
    } else {
        format!("{registry}/{namespace}/{model}:{tag}")
    };
    validate_ollama_model_name(&name).ok()?;
    Some(name)
}

/// Scans `<models_dir>/manifests` offline (without starting `ollama serve`) to list pulled models.
///
/// Enforces bounded traversal across all 4 levels (max 2048 entries, max 512 manifests) and
/// ignores symlinks fail-closed (H5-06).
pub fn discover_local_ollama_models(models_dir: Option<&Path>) -> Vec<OllamaModelInfo> {
    discover_local_ollama_models_with_limits(
        models_dir,
        MAX_LOCAL_MANIFEST_ENTRIES,
        MAX_LOCAL_MANIFEST_SCAN,
    )
}

fn read_sorted_dir_entries(
    dir: &Path,
    max_read: usize,
    priority_name: Option<&str>,
) -> Vec<std::fs::DirEntry> {
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut items: Vec<(String, std::fs::DirEntry)> = Vec::new();
    let mut saw_priority = false;
    for entry in read_dir.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if priority_name.is_some_and(|p| name == p) {
            saw_priority = true;
        }
        items.push((name, entry));
        if items.len() >= max_read {
            break;
        }
    }
    if let Some(prio) = priority_name
        && !saw_priority
        && let Ok(read_dir_prio) = std::fs::read_dir(dir)
    {
        for entry in read_dir_prio.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == prio {
                items.push((name, entry));
                break;
            }
        }
    }
    items.sort_by(|(name_a, _), (name_b, _)| {
        let prio_a = priority_name.is_some_and(|p| name_a == p);
        let prio_b = priority_name.is_some_and(|p| name_b == p);
        prio_b.cmp(&prio_a).then_with(|| name_a.cmp(name_b))
    });
    items.into_iter().map(|(_, entry)| entry).collect()
}

fn discover_local_ollama_models_with_limits(
    models_dir: Option<&Path>,
    max_entries: usize,
    max_manifests: usize,
) -> Vec<OllamaModelInfo> {
    let owned_default;
    let base_dir = match models_dir {
        Some(dir) => dir,
        None => match default_ollama_models_dir() {
            Some(dir) => {
                owned_default = dir;
                owned_default.as_path()
            }
            None => return Vec::new(),
        },
    };
    if validate_local_path(base_dir).is_err() {
        return Vec::new();
    }
    let Ok(base_meta) = std::fs::symlink_metadata(base_dir) else {
        return Vec::new();
    };
    if base_meta.file_type().is_symlink() || !base_meta.is_dir() {
        return Vec::new();
    }
    let manifests_root = base_dir.join("manifests");
    let Ok(root_meta) = std::fs::symlink_metadata(&manifests_root) else {
        return Vec::new();
    };
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Vec::new();
    }

    let mut seen = BTreeSet::new();
    let mut models = Vec::new();
    let mut entries_visited = 0_usize;
    let mut manifests_scanned = 0_usize;
    let per_dir_cap = max_entries.saturating_mul(4).clamp(64, 16_384);

    let registries =
        read_sorted_dir_entries(&manifests_root, per_dir_cap, Some("registry.ollama.ai"));
    'scan: for reg_entry in registries {
        if entries_visited >= max_entries || manifests_scanned >= max_manifests {
            break 'scan;
        }
        entries_visited += 1;
        let Ok(reg_ft) = reg_entry.file_type() else {
            continue;
        };
        if reg_ft.is_symlink() || !reg_ft.is_dir() {
            continue;
        }
        let reg_name = reg_entry.file_name().to_string_lossy().into_owned();
        let namespaces = read_sorted_dir_entries(&reg_entry.path(), per_dir_cap, Some("library"));
        for ns_entry in namespaces {
            if entries_visited >= max_entries || manifests_scanned >= max_manifests {
                break 'scan;
            }
            entries_visited += 1;
            let Ok(ns_ft) = ns_entry.file_type() else {
                continue;
            };
            if ns_ft.is_symlink() || !ns_ft.is_dir() {
                continue;
            }
            let ns_name = ns_entry.file_name().to_string_lossy().into_owned();
            let model_dirs = read_sorted_dir_entries(&ns_entry.path(), per_dir_cap, None);
            for model_entry in model_dirs {
                if entries_visited >= max_entries || manifests_scanned >= max_manifests {
                    break 'scan;
                }
                entries_visited += 1;
                let Ok(model_ft) = model_entry.file_type() else {
                    continue;
                };
                if model_ft.is_symlink() || !model_ft.is_dir() {
                    continue;
                }
                let model_name = model_entry.file_name().to_string_lossy().into_owned();
                let tag_files = read_sorted_dir_entries(&model_entry.path(), per_dir_cap, None);
                for tag_entry in tag_files {
                    if entries_visited >= max_entries || manifests_scanned >= max_manifests {
                        break 'scan;
                    }
                    entries_visited += 1;
                    manifests_scanned += 1;
                    let Ok(tag_ft) = tag_entry.file_type() else {
                        continue;
                    };
                    if tag_ft.is_symlink() || !tag_ft.is_file() {
                        continue;
                    }
                    let tag_name = tag_entry.file_name().to_string_lossy().into_owned();
                    if let Some(full_name) =
                        format_manifest_model_name(&reg_name, &ns_name, &model_name, &tag_name)
                        && seen.insert(full_name.clone())
                    {
                        let size_bytes = parse_manifest_total_size(&tag_entry.path());
                        models.push(OllamaModelInfo {
                            name: full_name,
                            size_bytes,
                            parameter_size: None,
                            quantization_level: None,
                            family: None,
                            modified_at: None,
                            source: OllamaModelSource::LocalManifest,
                            size_fit_estimate: SizeFitEstimate::Unknown,
                        });
                    }
                }
            }
        }
    }

    models.sort_by(|a, b| a.name.cmp(&b.name));
    models
}

fn parse_manifest_total_size(manifest_path: &Path) -> Option<u64> {
    let meta = std::fs::symlink_metadata(manifest_path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = opts.open(manifest_path).ok()?;
    let mut buf = Vec::new();
    file.by_ref().take(64 * 1024).read_to_end(&mut buf).ok()?;
    let json: serde_json::Value = serde_json::from_slice(&buf).ok()?;
    let mut total: u64 = 0;
    if let Some(cfg_size) = json
        .get("config")
        .and_then(|c| c.get("size"))
        .and_then(serde_json::Value::as_u64)
    {
        total = total.saturating_add(cfg_size);
    }
    if let Some(layers) = json.get("layers").and_then(serde_json::Value::as_array) {
        for layer in layers {
            if let Some(sz) = layer.get("size").and_then(serde_json::Value::as_u64) {
                total = total.saturating_add(sz);
            }
        }
    }
    (total > 0).then_some(total)
}

/// Probes only the version of an installed `ollama` executable without scanning local manifests.
pub fn probe_ollama_version(binary_path: &Path) -> Result<Option<String>, EngineError> {
    let resolved = resolve_ollama_binary(binary_path).ok_or_else(|| EngineError::NotFound {
        engine: binary_path.display().to_string(),
    })?;
    let (_status, stdout, stderr) =
        run_probe_command(&resolved, &["--version"], DEFAULT_PROBE_TIMEOUT, None)?;
    let combined = if stderr.is_empty() {
        stdout
    } else if stdout.is_empty() {
        stderr
    } else {
        format!("{stdout}\n{stderr}")
    };
    Ok(parse_ollama_version(&combined))
}

/// Probes an installed `ollama` executable's version and locally stored model manifests.
pub fn probe_ollama_binary(binary_path: &Path) -> Result<OllamaProbeResult, EngineError> {
    let resolved = resolve_ollama_binary(binary_path).ok_or_else(|| EngineError::NotFound {
        engine: binary_path.display().to_string(),
    })?;
    let version = probe_ollama_version(&resolved)?;
    let models = discover_local_ollama_models(None);
    Ok(OllamaProbeResult {
        binary_path: resolved,
        version,
        models,
    })
}

fn validate_loopback_ollama_endpoint(host: &str, port: u16) -> Result<String, EngineError> {
    if host != DEFAULT_HOST {
        return Err(EngineError::InvalidConfig(format!(
            "refusing non-loopback Ollama host '{host}'"
        )));
    }
    if port == 0 {
        return Err(EngineError::InvalidConfig(
            "Ollama port must be greater than 0".to_owned(),
        ));
    }
    Ok(format!("http://{DEFAULT_HOST}:{port}"))
}

fn build_loopback_ollama_client(timeout: Duration) -> Result<Client, EngineError> {
    crate::loopback_http::build_loopback_http_client(Some(timeout))
        .map_err(|err| EngineError::Runtime(format!("failed to build Ollama HTTP client: {err}")))
}

fn read_bounded_http_body(resp: reqwest::blocking::Response) -> Result<String, EngineError> {
    crate::loopback_http::read_bounded_http_body(resp, MAX_OLLAMA_API_BYTES)
        .map_err(|err| EngineError::Runtime(format!("failed reading Ollama API response: {err}")))
}

/// Polls Ollama's `GET /api/version` endpoint on strict loopback `127.0.0.1:<port>`.
pub fn check_ollama_health(host: &str, port: u16, timeout: Duration) -> HealthCheckResult {
    let Ok(client) = build_loopback_ollama_client(timeout) else {
        return HealthCheckResult::Unhealthy {
            reason: "failed to build loopback HTTP client".to_owned(),
        };
    };
    check_ollama_health_with_client(&client, host, port, timeout)
}

pub(crate) fn check_ollama_health_with_client(
    client: &Client,
    host: &str,
    port: u16,
    timeout: Duration,
) -> HealthCheckResult {
    let Ok(base) = validate_loopback_ollama_endpoint(host, port) else {
        return HealthCheckResult::Unhealthy {
            reason: "refused non-loopback Ollama endpoint".to_owned(),
        };
    };
    let url = format!("{base}/api/version");
    match client.get(&url).timeout(timeout).send() {
        Ok(resp) => {
            if resp.status().is_success() {
                HealthCheckResult::Ready
            } else {
                HealthCheckResult::Unhealthy {
                    reason: format!("Ollama /api/version returned HTTP {}", resp.status()),
                }
            }
        }
        Err(err) => HealthCheckResult::Unhealthy {
            reason: format!("Ollama health check failed: {err}"),
        },
    }
}

/// Queries live installed models from `GET http://127.0.0.1:<port>/api/tags`.
pub fn fetch_ollama_models(
    host: &str,
    port: u16,
    timeout: Duration,
) -> Result<Vec<OllamaModelInfo>, EngineError> {
    let base = validate_loopback_ollama_endpoint(host, port)?;
    let client = build_loopback_ollama_client(timeout)?;
    let resp = client
        .get(format!("{base}/api/tags"))
        .send()
        .map_err(|err| EngineError::Runtime(format!("Ollama /api/tags request failed: {err}")))?;
    if !resp.status().is_success() {
        return Err(EngineError::Runtime(format!(
            "Ollama /api/tags returned HTTP {}",
            resp.status()
        )));
    }
    let body = read_bounded_http_body(resp)?;
    parse_ollama_tags_json(&body)
}

/// Queries currently loaded models from `GET http://127.0.0.1:<port>/api/ps`.
pub fn fetch_ollama_running_models(
    host: &str,
    port: u16,
    timeout: Duration,
) -> Result<Vec<OllamaRunningModel>, EngineError> {
    let base = validate_loopback_ollama_endpoint(host, port)?;
    let client = build_loopback_ollama_client(timeout)?;
    let resp = client
        .get(format!("{base}/api/ps"))
        .send()
        .map_err(|err| EngineError::Runtime(format!("Ollama /api/ps request failed: {err}")))?;
    if !resp.status().is_success() {
        return Err(EngineError::Runtime(format!(
            "Ollama /api/ps returned HTTP {}",
            resp.status()
        )));
    }
    let body = read_bounded_http_body(resp)?;
    parse_ollama_ps_json(&body)
}

/// Preloads an installed Ollama model with optional runtime parameters (`num_ctx`, `num_thread`,
/// `num_gpu`, `num_batch`) and `keep_alive` via `POST http://127.0.0.1:<port>/api/generate`.
pub fn preload_ollama_model(
    host: &str,
    port: u16,
    model: &str,
    options: &OllamaModelOptions,
    keep_alive: Option<&str>,
    timeout: Duration,
) -> Result<(), EngineError> {
    validate_ollama_model_name(model)?;
    let base = validate_loopback_ollama_endpoint(host, port)?;
    let client = build_loopback_ollama_client(timeout)?;

    let mut payload = serde_json::Map::new();
    payload.insert(
        "model".to_owned(),
        serde_json::Value::String(model.trim().to_owned()),
    );
    payload.insert(
        "prompt".to_owned(),
        serde_json::Value::String(String::new()),
    );
    payload.insert("stream".to_owned(), serde_json::Value::Bool(false));
    if let Some(ka) = keep_alive {
        payload.insert(
            "keep_alive".to_owned(),
            serde_json::Value::String(ka.to_owned()),
        );
    }
    if !options.is_empty()
        && let Ok(opts_val) = serde_json::to_value(options)
    {
        payload.insert("options".to_owned(), opts_val);
    }

    let resp = client
        .post(format!("{base}/api/generate"))
        .json(&serde_json::Value::Object(payload))
        .send()
        .map_err(|err| EngineError::Runtime(format!("Ollama model preload failed: {err}")))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = read_bounded_http_body(resp).unwrap_or_default();
        return Err(EngineError::Runtime(format!(
            "Ollama failed to load model '{model}' (HTTP {status}): {}",
            truncate_and_sanitize_error_body(&body)
        )));
    }
    let _ = read_bounded_http_body(resp);
    Ok(())
}

/// Unloads a loaded Ollama model immediately via `POST /api/generate` with `keep_alive: 0`.
pub fn unload_ollama_model(
    host: &str,
    port: u16,
    model: &str,
    timeout: Duration,
) -> Result<(), EngineError> {
    validate_ollama_model_name(model)?;
    let base = validate_loopback_ollama_endpoint(host, port)?;
    let client = build_loopback_ollama_client(timeout)?;
    let payload = serde_json::json!({
        "model": model.trim(),
        "prompt": "",
        "stream": false,
        "keep_alive": 0,
    });
    let resp = client
        .post(format!("{base}/api/generate"))
        .json(&payload)
        .send()
        .map_err(|err| EngineError::Runtime(format!("Ollama model unload failed: {err}")))?;
    if !resp.status().is_success() {
        return Err(EngineError::Runtime(format!(
            "Ollama unload returned HTTP {}",
            resp.status()
        )));
    }
    let _ = read_bounded_http_body(resp);
    Ok(())
}

/// Object-safe [`Engine`] implementation managing a loopback `ollama serve` process.
#[derive(Debug)]
pub struct OllamaEngine {
    manager: EngineManager,
    explicit_binary: Option<PathBuf>,
}

impl OllamaEngine {
    /// Creates a new [`OllamaEngine`] backed by [`EngineManager`].
    pub fn new(paths: SpeediaPaths, explicit_binary: Option<PathBuf>) -> Self {
        Self {
            manager: EngineManager::new(paths),
            explicit_binary,
        }
    }

    /// Exposes the underlying [`EngineManager`] for log inspection and runtime snapshots.
    pub fn manager(&self) -> &EngineManager {
        &self.manager
    }

    fn resolve_binary(&self) -> Result<PathBuf, EngineError> {
        discover_ollama_binary(self.explicit_binary.as_deref()).ok_or_else(|| {
            EngineError::NotFound {
                engine: ollama_exe_name().to_owned(),
            }
        })
    }

    fn request_to_config(request: &EngineLaunchRequest) -> (EngineConfig, Option<String>) {
        let cfg = EngineConfig {
            host: request.host.clone(),
            port: request.port,
            ..EngineConfig::default()
        };
        let model_str = request.model_path.to_string_lossy().trim().to_owned();
        let model_name = (!model_str.is_empty()).then_some(model_str);
        (cfg, model_name)
    }
}

impl Engine for OllamaEngine {
    fn id(&self) -> &'static str {
        "ollama"
    }

    fn kind(&self) -> EngineKind {
        EngineKind::Ollama
    }

    fn probe(&self) -> Result<EngineCapabilities, EngineError> {
        let binary = self.resolve_binary()?;
        let probed = probe_ollama_binary(&binary)?;
        Ok(EngineCapabilities {
            version: probed.version,
            supported_flags: vec![
                "OLLAMA_HOST".to_owned(),
                "OLLAMA_CONTEXT_LENGTH".to_owned(),
                "OLLAMA_FLASH_ATTENTION".to_owned(),
                "OLLAMA_KV_CACHE_TYPE".to_owned(),
                "OLLAMA_KEEP_ALIVE".to_owned(),
                "OLLAMA_NUM_PARALLEL".to_owned(),
                "OLLAMA_MAX_LOADED_MODELS".to_owned(),
                "OLLAMA_NO_CLOUD".to_owned(),
                "OLLAMA_ORIGINS".to_owned(),
            ],
            backends: vec!["ollama".to_owned()],
        })
    }

    fn build_command(&self, request: &EngineLaunchRequest) -> Result<Vec<String>, EngineError> {
        request.validate()?;
        let binary = self.resolve_binary()?;
        let (cfg, model_name) = Self::request_to_config(request);
        let built = build_ollama_env(&binary.to_string_lossy(), &cfg, model_name.as_deref(), None)?;
        Ok(built.args)
    }

    fn start(&mut self, request: &EngineLaunchRequest) -> Result<(), EngineError> {
        request.validate()?;
        let binary = self.resolve_binary()?;
        let (cfg, model_name) = Self::request_to_config(request);
        self.manager
            .start_ollama(&binary, cfg, model_name, LifecycleOptions::default())?;
        Ok(())
    }

    fn stop(&mut self) -> Result<(), EngineError> {
        self.manager.stop()?;
        Ok(())
    }

    fn status(&self) -> EngineStatus {
        self.manager.snapshot().status
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_ollama_env_enforces_loopback_maps_vars_and_reports_omitted_flags() {
        let mut cfg = EngineConfig {
            host: "127.0.0.1".to_owned(),
            port: 11434,
            ctx_size: Some(8192),
            threads: Some(6),
            gpu_layers: Some(32),
            batch_size: Some(512),
            ubatch_size: Some(256),
            flash_attn: Some(FlashAttnMode::On),
            cache_type_k: Some(KvCacheType::Q8_0),
            cache_type_v: Some(KvCacheType::Q8_0),
            mlock: true,
            cpu_moe: true,
            ..EngineConfig::default()
        };

        let built = build_ollama_env("ollama", &cfg, Some("qwen2.5:3b"), Some(300))
            .expect("build ollama env");
        assert_eq!(built.args, vec!["ollama", "serve"]);
        assert_eq!(built.model_name.as_deref(), Some("qwen2.5:3b"));
        assert!(
            built
                .env_vars
                .contains(&("OLLAMA_HOST".to_owned(), "127.0.0.1:11434".to_owned()))
        );
        assert!(
            built
                .env_vars
                .contains(&("OLLAMA_CONTEXT_LENGTH".to_owned(), "8192".to_owned()))
        );
        assert!(
            built
                .env_vars
                .contains(&("OLLAMA_FLASH_ATTENTION".to_owned(), "1".to_owned()))
        );
        assert!(
            built
                .env_vars
                .contains(&("OLLAMA_KV_CACHE_TYPE".to_owned(), "q8_0".to_owned()))
        );
        assert!(
            built
                .env_vars
                .contains(&("OLLAMA_KEEP_ALIVE".to_owned(), "300s".to_owned()))
        );
        assert!(
            built
                .env_vars
                .contains(&("OLLAMA_NUM_PARALLEL".to_owned(), "1".to_owned()))
        );
        assert!(
            built
                .env_vars
                .contains(&("OLLAMA_MAX_LOADED_MODELS".to_owned(), "1".to_owned()))
        );
        assert!(
            built
                .env_vars
                .contains(&("OLLAMA_NO_CLOUD".to_owned(), "1".to_owned()))
        );
        assert!(
            built
                .env_vars
                .contains(&("OLLAMA_ORIGINS".to_owned(), "http://127.0.0.1".to_owned()))
        );
        assert_eq!(built.request_options.num_ctx, Some(8192));
        assert_eq!(built.request_options.num_thread, Some(6));
        assert_eq!(built.request_options.num_gpu, Some(32));
        assert_eq!(built.request_options.num_batch, Some(512));
        assert!(built.omitted_flags.iter().any(|w| w.param == "mlock"));
        assert!(built.omitted_flags.iter().any(|w| w.param == "cpu_moe"));
        assert!(built.omitted_flags.iter().any(|w| w.param == "ubatch_size"));
        assert!(built.omitted_flags.iter().all(|w| {
            w.reason_code == OmittedFlagReasonCode::NotSupportedByOllama
                && !w.reason.to_ascii_lowercase().contains("llama.cpp")
        }));
        assert!(built.command_line.contains("OLLAMA_HOST=127.0.0.1:11434"));
        assert!(built.command_line.ends_with("ollama serve"));

        // Mixed K/V uses higher-precision cache conservatively with transparent warning.
        cfg.cache_type_k = Some(KvCacheType::F16);
        cfg.cache_type_v = Some(KvCacheType::Q4_0);
        let mixed = build_ollama_env("ollama", &cfg, None, None).expect("mixed kv");
        assert!(
            mixed
                .env_vars
                .contains(&("OLLAMA_KV_CACHE_TYPE".to_owned(), "f16".to_owned()))
        );
        assert!(mixed.omitted_flags.iter().any(|w| {
            w.flag == "OLLAMA_KV_CACHE_TYPE"
                && w.reason_code == OmittedFlagReasonCode::NotSupportedByOllama
        }));

        // Non-loopback hosts and port 0 must be rejected strictly (Decision D3).
        for bad_host in ["0.0.0.0", "localhost", "::1", "192.168.1.10"] {
            let bad_cfg = EngineConfig {
                host: bad_host.to_owned(),
                port: 11434,
                ..EngineConfig::default()
            };
            assert!(
                build_ollama_env("ollama", &bad_cfg, None, None).is_err(),
                "host '{bad_host}' must be rejected"
            );
        }
        let zero_port = EngineConfig {
            port: 0,
            ..EngineConfig::default()
        };
        assert!(build_ollama_env("ollama", &zero_port, None, None).is_err());
    }

    #[test]
    fn parses_real_ollama_version_tags_ps_and_manifest_layout() {
        assert_eq!(
            parse_ollama_version("ollama version is 0.33.2\n"),
            Some("0.33.2".to_owned())
        );
        assert_eq!(
            parse_ollama_version(
                "Warning: could not connect to a running Ollama instance\nWarning: client version is 0.33.2\n"
            ),
            Some("0.33.2".to_owned())
        );
        assert_eq!(
            parse_ollama_version(r#"{"version":"0.33.2"}"#),
            Some("0.33.2".to_owned())
        );

        let tags_json = r#"{
            "models": [
                {
                    "name": "qwen2.5:3b",
                    "modified_at": "2026-12-20T12:00:00Z",
                    "size": 1929912432,
                    "details": {
                        "family": "qwen2",
                        "parameter_size": "3.1B",
                        "quantization_level": "Q4_K_M"
                    }
                }
            ]
        }"#;
        let models = parse_ollama_tags_json(tags_json).expect("parse /api/tags");
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].name, "qwen2.5:3b");
        assert_eq!(models[0].size_bytes, Some(1_929_912_432));
        assert_eq!(models[0].parameter_size.as_deref(), Some("3.1B"));
        assert_eq!(models[0].quantization_level.as_deref(), Some("Q4_K_M"));
        assert_eq!(models[0].source, OllamaModelSource::LiveApi);

        let ps_json = r#"{
            "models": [
                {
                    "name": "qwen2.5:3b",
                    "size": 2400000000,
                    "size_vram": 1800000000,
                    "context_length": 4096
                }
            ]
        }"#;
        let running = parse_ollama_ps_json(ps_json).expect("parse /api/ps");
        assert_eq!(running.len(), 1);
        assert_eq!(running[0].name, "qwen2.5:3b");
        assert_eq!(running[0].context_length, Some(4096));

        assert_eq!(
            format_manifest_model_name("registry.ollama.ai", "library", "qwen2.5", "3b"),
            Some("qwen2.5:3b".to_owned())
        );
        assert_eq!(
            format_manifest_model_name(
                "registry.ollama.ai",
                "fluffy",
                "l3-8b-stheno-v3.2",
                "q5_K_M"
            ),
            Some("fluffy/l3-8b-stheno-v3.2:q5_K_M".to_owned())
        );
        assert_eq!(
            format_manifest_model_name("ghcr.io", "acme", "custom-llm", "v1"),
            Some("ghcr.io/acme/custom-llm:v1".to_owned())
        );
    }

    #[test]
    fn discovers_local_ollama_manifests_offline_safely() {
        let root =
            std::env::temp_dir().join(format!("speedia_ollama_manifests_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);

        let qwen_dir = root.join("manifests/registry.ollama.ai/library/qwen2.5");
        let custom_dir = root.join("manifests/registry.ollama.ai/fluffy/l3-8b");
        std::fs::create_dir_all(&qwen_dir).expect("create qwen dir");
        std::fs::create_dir_all(&custom_dir).expect("create custom dir");
        std::fs::write(
            qwen_dir.join("3b"),
            br#"{"config":{"size":500},"layers":[{"size":1500000000}]}"#,
        )
        .expect("write qwen manifest");
        std::fs::write(custom_dir.join("q5_K_M"), b"{}").expect("write custom manifest");

        let found = discover_local_ollama_models(Some(&root));
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].name, "fluffy/l3-8b:q5_K_M");
        assert_eq!(found[0].size_bytes, None);
        assert_eq!(found[1].name, "qwen2.5:3b");
        assert_eq!(found[1].size_bytes, Some(1_500_000_500));
        assert_eq!(found[1].source, OllamaModelSource::LocalManifest);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn validates_ollama_model_names_strictly() {
        assert!(validate_ollama_model_name("qwen2.5:3b").is_ok());
        assert!(validate_ollama_model_name("llama3.2:latest").is_ok());
        assert!(validate_ollama_model_name("fluffy/l3-8b-stheno-v3.2:q5_K_M").is_ok());
        assert!(validate_ollama_model_name("").is_err());
        assert!(validate_ollama_model_name("-flag").is_err());
        assert!(validate_ollama_model_name("../escape").is_err());
        assert!(validate_ollama_model_name("bad model").is_err());
        assert!(validate_ollama_model_name("model;rm").is_err());
    }

    #[test]
    fn build_ollama_env_rejects_out_of_range_catalog_parameters_and_bad_schema() {
        let invalid_cases = [
            EngineConfig {
                threads: Some(0),
                ..EngineConfig::default()
            },
            EngineConfig {
                threads: Some(257),
                ..EngineConfig::default()
            },
            EngineConfig {
                ctx_size: Some(64),
                ..EngineConfig::default()
            },
            EngineConfig {
                ctx_size: Some(2_000_000),
                ..EngineConfig::default()
            },
            EngineConfig {
                batch_size: Some(0),
                ..EngineConfig::default()
            },
            EngineConfig {
                batch_size: Some(20_000),
                ..EngineConfig::default()
            },
            EngineConfig {
                ubatch_size: Some(0),
                ..EngineConfig::default()
            },
            EngineConfig {
                gpu_layers: Some(1000),
                ..EngineConfig::default()
            },
            EngineConfig {
                n_cpu_moe: Some(257),
                ..EngineConfig::default()
            },
            EngineConfig {
                schema: "wrong.schema.v9".to_owned(),
                ..EngineConfig::default()
            },
            EngineConfig {
                model_path: "qwen2.5:3b\u{202E}evil".to_owned(),
                ..EngineConfig::default()
            },
        ];

        for bad in invalid_cases {
            assert!(
                build_ollama_env("ollama", &bad, Some("qwen2.5:3b"), None).is_err(),
                "expected invalid Ollama config to be rejected: {bad:?}"
            );
        }
    }

    #[test]
    fn strips_inherited_ollama_vars_and_validates_ollama_models_dir() {
        assert!(should_strip_inherited_ollama_env(std::ffi::OsStr::new(
            "OLLAMA_ORIGINS"
        )));
        assert!(should_strip_inherited_ollama_env(std::ffi::OsStr::new(
            "ollama_debug"
        )));
        assert!(!should_strip_inherited_ollama_env(std::ffi::OsStr::new(
            "PATH"
        )));

        let dir =
            std::env::temp_dir().join(format!("speedia_ollama_models_env_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp models dir");

        let valid =
            sanitized_inherited_ollama_models_from_env(Some(dir.as_os_str().to_os_string()));
        assert_eq!(valid, Some(dir.to_string_lossy().into_owned()));

        assert_eq!(
            sanitized_inherited_ollama_models_from_env(Some(std::ffi::OsString::from(
                r"\\server\share\models"
            ))),
            None
        );
        assert_eq!(
            sanitized_inherited_ollama_models_from_env(Some(std::ffi::OsString::from(
                "C:\\models\nInjected=1"
            ))),
            None
        );
        assert_eq!(
            sanitized_inherited_ollama_models_from_env(Some(std::ffi::OsString::from(
                dir.join("missing_subdir").as_os_str()
            ))),
            None
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_tags_and_ps_validating_names_bounds_and_error_truncation() {
        let mut entries = Vec::new();
        entries.push(serde_json::json!({ "name": "-flag" }));
        entries.push(serde_json::json!({ "name": "../escape" }));
        entries.push(serde_json::json!({
            "name": "valid:1b",
            "details": { "family": "x".repeat(300), "parameter_size": "1B\n\r" }
        }));
        for i in 0..600 {
            entries.push(serde_json::json!({ "name": format!("m{i}:latest") }));
        }
        let payload = serde_json::json!({ "models": entries }).to_string();
        let parsed = parse_ollama_tags_json(&payload).expect("parse tags");
        assert!(parsed.len() <= MAX_OLLAMA_API_MODELS);
        assert!(
            parsed
                .iter()
                .all(|m| validate_ollama_model_name(&m.name).is_ok())
        );
        let valid = parsed
            .iter()
            .find(|m| m.name == "valid:1b")
            .expect("valid entry");
        assert_eq!(
            valid.family.as_deref().map(str::len),
            Some(MAX_OLLAMA_FIELD_LEN)
        );
        assert_eq!(valid.parameter_size.as_deref(), Some("1B"));

        let ps_payload = serde_json::json!({
            "models": [
                { "name": "../bad" },
                { "name": "ok:latest", "context_length": 4096 }
            ]
        })
        .to_string();
        let ps = parse_ollama_ps_json(&ps_payload).expect("parse ps");
        assert_eq!(ps.len(), 1);
        assert_eq!(ps[0].name, "ok:latest");

        let huge_err = format!("err\n{}", "á".repeat(400));
        let truncated = truncate_and_sanitize_error_body(&huge_err);
        assert!(truncated.len() <= MAX_OLLAMA_ERROR_BODY_BYTES + "…".len());
        assert!(!truncated.contains('\n'));
    }

    #[test]
    fn discover_ollama_binary_is_fail_closed_for_explicit_path_and_checks_canonical_name() {
        let root = std::env::temp_dir().join(format!(
            "speedia_ollama_explicit_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create root");

        // Wrong executable name must be rejected.
        let wrong_bin = root.join("not-ollama.exe");
        std::fs::write(&wrong_bin, b"stub").expect("write wrong bin");
        assert!(resolve_ollama_binary(&wrong_bin).is_none());

        // Valid ollama executable placed in root.
        let valid_bin = root.join(ollama_exe_name());
        std::fs::write(&valid_bin, b"stub").expect("write valid bin");
        assert!(resolve_ollama_binary(&valid_bin).is_some());

        // Explicit missing path must NOT fall back to PATH even when a valid binary is on PATH.
        let missing = root.join("does_not_exist").join(ollama_exe_name());
        let old_path = std::env::var_os("PATH");
        // SAFETY: Test-local PATH check with immediate restore.
        unsafe {
            std::env::set_var("PATH", &root);
        }
        let explicit_res = discover_ollama_binary(Some(&missing));
        let auto_res = discover_ollama_binary(None);
        unsafe {
            match old_path {
                Some(p) => std::env::set_var("PATH", p),
                None => std::env::remove_var("PATH"),
            }
        }
        assert_eq!(explicit_res, None, "explicit missing path must fail closed");
        assert!(
            auto_res.is_some(),
            "auto discovery should find binary on PATH"
        );

        #[cfg(target_os = "windows")]
        {
            assert!(
                normalize_canonical_local_path(PathBuf::from(r"\\?\C:\Tools\ollama.exe")).is_ok()
            );
            assert!(
                normalize_canonical_local_path(PathBuf::from(r"\\?\UNC\evil\share\ollama.exe"))
                    .is_err()
            );
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn manifest_scanner_bounds_empty_dirs_across_all_levels_and_selects_home_per_os() {
        // On Unix, USERPROFILE must never shadow HOME.
        assert_eq!(
            select_home_dir_for_os(
                false,
                Some(std::ffi::OsString::from(r"C:\Users\alice")),
                Some(std::ffi::OsString::from("/home/alice")),
            ),
            Some(PathBuf::from("/home/alice"))
        );
        assert_eq!(
            select_home_dir_for_os(
                false,
                Some(std::ffi::OsString::from(r"C:\Users\alice")),
                None,
            ),
            None
        );
        assert_eq!(
            select_home_dir_for_os(
                true,
                Some(std::ffi::OsString::from(r"C:\Users\alice")),
                Some(std::ffi::OsString::from("/home/alice")),
            ),
            Some(PathBuf::from(r"C:\Users\alice"))
        );

        let root = std::env::temp_dir().join(format!(
            "speedia_ollama_manifest_bound_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let manifests = root.join("manifests");
        for i in 0..40 {
            std::fs::create_dir_all(manifests.join(format!("reg_{i:02}")))
                .expect("create empty registry dir");
        }
        let target = manifests.join("z_registry/library/qwen");
        std::fs::create_dir_all(&target).expect("create target dir");
        std::fs::write(target.join("3b"), b"{}").expect("write manifest");

        // Budget of 10 entries stops well before scanning all 40 empty top-level dirs.
        let bounded = discover_local_ollama_models_with_limits(Some(&root), 10, 512);
        assert!(
            bounded.is_empty(),
            "expected budget to stop before reaching z_registry, got {bounded:?}"
        );

        // SPD-07: `registry.ollama.ai/library` is prioritized ahead of alphabetically earlier dirs.
        let official = manifests.join("registry.ollama.ai/library/qwen");
        std::fs::create_dir_all(&official).expect("create official dir");
        std::fs::write(official.join("3b"), b"{}").expect("write official manifest");
        let prioritized = discover_local_ollama_models_with_limits(Some(&root), 10, 512);
        assert_eq!(prioritized.len(), 1);
        assert_eq!(prioritized[0].name, "qwen:3b");

        let _ = std::fs::remove_dir_all(&root);
    }
}
