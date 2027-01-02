//! Shareable, privacy-preserving benchmark report contract (`speedia.bench_report.v1`).
//!
//! Designed to be reused identically by Rust (`speedia-core`), Python (GitHub Actions CI),
//! and Zod (`SpeedIA-Web`):
//! - Strict 8192-byte UTF-8 cap.
//! - Zero PII, zero local file paths, zero host/port/override-tensor fields.
//! - Date truncated to UTC day (`YYYY-MM-DD`).
//! - Arithmetic coherence verified against `defaults*` when present.
//! - Decision D10: imported reports only act as seed candidates; they are never persisted
//!   as measured local results without running `llama-bench` on the host.
//! - Decision D18: newer schema versions return [`CoreError::NewerSchema`].

use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::catalog::ParamCatalog;
use crate::engine_config::{EngineConfig, FlashAttnFlagStyle, FlashAttnMode, SupportedFlags};
use crate::gguf::ModelInfo;
use crate::hardware::{HardwareFingerprint, PowerState};
use crate::hw_profile::{HwProfileV1, MAX_CPU_MODEL_LENGTH};
use crate::planner::{KvCacheType, PlanRequest, plan_memory, plan_memory_with_overrides};
use crate::tuner::{TunerReport, compute_hardware_hash};
use crate::{
    CoreError, OptimizationGoal, has_control_or_bidi, parse_schema_version,
    strip_unsafe_display_chars,
};

/// Expected `"schema"` identifier for `speedia.bench_report.v1`.
pub const BENCH_REPORT_SCHEMA_ID: &str = "speedia.bench_report.v1";

/// Expected `"schemaVersion"` integer for `speedia.bench_report.v1`.
pub const BENCH_REPORT_SCHEMA_VERSION: u32 = 1;

/// Maximum UTF-8 byte length of a serialized `speedia.bench_report.v1` JSON document (8 KiB).
pub const MAX_BENCH_REPORT_BYTES: usize = 8192;

/// Maximum character length of `hardware.gpuName`.
pub const MAX_GPU_NAME_LEN: usize = 80;

/// Maximum character length of `model.name`.
pub const MAX_MODEL_NAME_LEN: usize = 96;

/// Maximum character length of `speediaVersion`.
pub const MAX_SPEEDIA_VERSION_LEN: usize = 32;

/// Maximum character length of `model.architecture`.
pub const MAX_ARCH_LEN: usize = 64;

/// Maximum character length of `model.sizeLabel`.
pub const MAX_SIZE_LABEL_LEN: usize = 32;

/// Maximum character length of `model.quantization`.
pub const MAX_QUANTIZATION_LEN: usize = 48;

/// Maximum character length of `engine.version`.
pub const MAX_ENGINE_VERSION_LEN: usize = 80;

/// Maximum character length of each backend identifier.
pub const MAX_BACKEND_NAME_LEN: usize = 32;

/// Maximum number of entries in `engine.backends`.
pub const MAX_BACKENDS: usize = 8;

/// Maximum plausible token generation speed in tok/s.
pub const MAX_TG_TPS: f64 = 5_000.0;

/// Maximum plausible prompt processing speed in tok/s.
pub const MAX_PP_TPS: f64 = 50_000.0;

/// Maximum allowed rounding discrepancy (in percentage points) for delta coherence checks.
pub const DELTA_COHERENCE_TOLERANCE_PP: f64 = 0.5;

const MAX_MODEL_FILE_SIZE_BYTES: u64 = 2_000_000_000_000;
const MAX_CPU_ARCH_LEN: usize = 32;
const MAX_EXPERT_COUNT: u32 = 4096;
const MIN_RAM_SPEED_MTS: u32 = 100;
const MAX_RAM_SPEED_MTS: u32 = 30_000;
const MIN_RAM_CHANNELS: u8 = 1;
const MAX_RAM_CHANNELS: u8 = 16;
const MAX_WORKLOAD_TOKENS: u32 = 1_048_576;
const MAX_WORKLOAD_REPS: u32 = 100;
const MIN_CATALOG_CTX_SIZE: u32 = 128;

const UNIX_PATH_MARKERS: &[&str] = &[
    "/users/",
    "/home/",
    "/root/",
    "/volumes/",
    "/mnt/",
    "/tmp/",
    "/var/",
    "/etc/",
    "/opt/",
    "/library/",
    "/private/",
    "/proc/",
    "/sys/",
];

/// Power state recorded alongside a benchmark report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BenchPowerState {
    Ac,
    Battery,
    Unknown,
}

impl From<Option<PowerState>> for BenchPowerState {
    fn from(value: Option<PowerState>) -> Self {
        match value {
            Some(PowerState::Ac) => Self::Ac,
            Some(PowerState::Battery) => Self::Battery,
            None => Self::Unknown,
        }
    }
}

/// Inference engine kind covered by `speedia.bench_report.v1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BenchEngineKind {
    #[serde(rename = "llama_cpp")]
    LlamaCpp,
}

/// Non-PII hardware summary extending [`HwProfileV1`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BenchHardwareSummary {
    pub profile: HwProfileV1,
    pub os_family: String,
    pub cpu_arch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ram_speed_mts: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ram_channels: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_backend: Option<String>,
    pub power_state: BenchPowerState,
    pub hardware_hash: String,
}

/// Non-PII model metadata summary (no `model_path` or directories).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BenchModelSummary {
    pub model_fast_hash: String,
    pub name: String,
    pub architecture: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_label: Option<String>,
    pub quantization: String,
    pub file_size_bytes: u64,
    pub is_moe: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expert_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expert_used_count: Option<u32>,
}

/// Engine identity recorded for the benchmark run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BenchEngineSummary {
    pub kind: BenchEngineKind,
    pub version: String,
    pub backends: Vec<String>,
}

/// Benchmark workload parameters and completion flags.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BenchWorkloadSummary {
    pub goal: OptimizationGoal,
    pub workload_signature: String,
    pub allow_kv_quality_loss: bool,
    pub extended_thermal_test: bool,
    pub completed: bool,
    pub throttling_detected: bool,
}

/// Measured throughput summary and deltas against `llama.cpp` defaults.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BenchResultsSummary {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub defaults_pp_tps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub defaults_tg_tps: Option<f64>,
    pub heuristic_pp_tps: f64,
    pub heuristic_tg_tps: f64,
    pub chosen_pp_tps: f64,
    pub chosen_tg_tps: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tg_delta_vs_defaults_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pp_delta_vs_defaults_percent: Option<f64>,
    pub defaults_were_already_best: bool,
    pub heuristic_was_already_best: bool,
}

/// Closed whitelist of safe performance parameters shareable between machines.
///
/// Explicitly excludes `model_path`, `host`, `port`, `override_tensors`, and `metrics`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShareableBenchConfig {
    #[serde(default)]
    pub threads: Option<u32>,
    #[serde(default)]
    pub gpu_layers: Option<u32>,
    #[serde(default)]
    pub ctx_size: Option<u32>,
    #[serde(default)]
    pub batch_size: Option<u32>,
    #[serde(default)]
    pub ubatch_size: Option<u32>,
    #[serde(default)]
    pub flash_attn: Option<FlashAttnMode>,
    #[serde(default)]
    pub cache_type_k: Option<KvCacheType>,
    #[serde(default)]
    pub cache_type_v: Option<KvCacheType>,
    #[serde(default)]
    pub no_mmap: bool,
    #[serde(default)]
    pub mlock: bool,
    #[serde(default)]
    pub no_op_offload: bool,
    #[serde(default)]
    pub cpu_moe: bool,
    #[serde(default)]
    pub n_cpu_moe: Option<u32>,
}

/// Safe local [`EngineConfig`] derived from a [`ShareableBenchConfig`] plus adjustment notes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeedConfigResolution {
    pub config: EngineConfig,
    pub adjustments: Vec<String>,
}

/// Shareable community benchmark report (`speedia.bench_report.v1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BenchReportV1 {
    pub schema: String,
    pub schema_version: u32,
    pub speedia_version: String,
    pub created_at_utc: String,
    pub hardware: BenchHardwareSummary,
    pub model: BenchModelSummary,
    pub engine: BenchEngineSummary,
    pub workload: BenchWorkloadSummary,
    pub results: BenchResultsSummary,
    pub winning_config: ShareableBenchConfig,
}

/// Formats a Unix timestamp (seconds) as a UTC calendar date `YYYY-MM-DD`.
///
/// Uses Howard Hinnant's civil-from-days algorithm with zero external dependencies.
pub fn format_utc_date_from_unix_secs(unix_secs: u64) -> String {
    let z = (unix_secs / 86_400) as i64 + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    format!("{year:04}-{m:02}-{d:02}")
}

/// Returns the current UTC calendar date formatted as `YYYY-MM-DD`.
pub fn current_utc_date() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_utc_date_from_unix_secs(secs)
}

fn is_leap_year(year: u32) -> bool {
    (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

fn is_valid_utc_date(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let year = &s[0..4];
    let month = &s[5..7];
    let day = &s[8..10];
    if !year.bytes().all(|b| b.is_ascii_digit())
        || !month.bytes().all(|b| b.is_ascii_digit())
        || !day.bytes().all(|b| b.is_ascii_digit())
    {
        return false;
    }
    let (Ok(y), Ok(m), Ok(d)) = (
        year.parse::<u32>(),
        month.parse::<u32>(),
        day.parse::<u32>(),
    ) else {
        return false;
    };
    (2020..=2100).contains(&y) && (1..=12).contains(&m) && d >= 1 && d <= days_in_month(y, m)
}

fn is_lower_hex_64(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn is_email_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'%' | b'+' | b'-')
}

fn contains_email(s: &str) -> bool {
    let bytes = s.as_bytes();
    for (at_idx, &b) in bytes.iter().enumerate() {
        if b != b'@' {
            continue;
        }
        let mut start = at_idx;
        while start > 0 && is_email_char(bytes[start - 1]) {
            start -= 1;
        }
        let mut end = at_idx + 1;
        while end < bytes.len()
            && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'.' | b'-'))
        {
            end += 1;
        }
        if start == at_idx || end <= at_idx + 1 {
            continue;
        }
        let domain = &s[at_idx + 1..end];
        if let Some((prefix, tld)) = domain.rsplit_once('.')
            && !prefix.is_empty()
            && tld.len() >= 2
            && tld.bytes().all(|c| c.is_ascii_alphabetic())
        {
            return true;
        }
    }
    false
}

fn contains_ipv4(s: &str) -> bool {
    let bytes = s.as_bytes();
    let is_token_char = |b: u8| b.is_ascii_alphanumeric() || b == b'.';
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && is_token_char(bytes[i]) {
            i += 1;
        }
        let token = &s[start..i];
        let mut parts = token.split('.');
        let mut octets = [0u8; 4];
        let mut valid = true;
        for slot in &mut octets {
            match parts.next() {
                Some(part)
                    if !part.is_empty()
                        && part.len() <= 3
                        && part.bytes().all(|b| b.is_ascii_digit()) =>
                {
                    match part.parse::<u8>() {
                        Ok(val) => *slot = val,
                        Err(_) => {
                            valid = false;
                            break;
                        }
                    }
                }
                _ => {
                    valid = false;
                    break;
                }
            }
        }
        if valid && parts.next().is_none() {
            return true;
        }
    }
    false
}

/// Checks whether `s` contains local file paths, URLs, emails, or IPv4 addresses.
fn contains_local_path_or_pii(s: &str) -> Option<&'static str> {
    if s.contains('\\') {
        return Some("backslash path");
    }
    let bytes = s.as_bytes();
    for win in bytes.windows(3) {
        if win[0].is_ascii_alphabetic() && win[1] == b':' && win[2] == b'/' {
            return Some("Windows drive path");
        }
    }
    let trimmed = s.trim_start();
    if trimmed.starts_with('/')
        || trimmed.starts_with("~/")
        || trimmed.starts_with("./")
        || trimmed.starts_with("../")
    {
        return Some("local filesystem path");
    }
    let lower = s.to_ascii_lowercase();
    if lower.contains("file://") || lower.contains("http://") || lower.contains("https://") {
        return Some("URL or file URI");
    }
    for marker in UNIX_PATH_MARKERS {
        if lower.contains(marker) {
            return Some("Unix filesystem path");
        }
    }
    if contains_email(s) {
        return Some("email address");
    }
    if contains_ipv4(s) {
        return Some("IPv4 address");
    }
    None
}

fn validate_safe_text(s: &str, field: &str, max_len: usize) -> Result<(), CoreError> {
    if has_control_or_bidi(s) {
        return Err(CoreError::Validation(format!(
            "bench report field '{field}' must not contain control or bidirectional characters"
        )));
    }
    let trimmed = s.trim();
    let len = trimmed.chars().count();
    if len == 0 || len > max_len {
        return Err(CoreError::Validation(format!(
            "bench report field '{field}' length must be 1..={max_len}"
        )));
    }
    if let Some(reason) = contains_local_path_or_pii(s) {
        return Err(CoreError::Validation(format!(
            "bench report field '{field}' rejected because it contains a {reason}"
        )));
    }
    Ok(())
}

fn sanitize_safe_text(raw: &str, max_len: usize) -> Option<String> {
    let cleaned = strip_unsafe_display_chars(raw);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    let truncated: String = trimmed.chars().take(max_len).collect();
    let final_str = truncated.trim();
    if final_str.is_empty() || contains_local_path_or_pii(final_str).is_some() {
        return None;
    }
    Some(final_str.to_owned())
}

fn is_valid_backend_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_BACKEND_NAME_LEN
        && s.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'+' | b'-')
        })
}

fn is_valid_cpu_arch(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_CPU_ARCH_LEN
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
}

fn is_valid_speedia_version(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_SPEEDIA_VERSION_LEN
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-'))
}

fn is_valid_workload_signature(s: &str) -> bool {
    let Some(rest) = s.strip_prefix('p') else {
        return false;
    };
    let Some((p_str, rest)) = rest.split_once("_g") else {
        return false;
    };
    let Some((g_str, r_str)) = rest.split_once("_r") else {
        return false;
    };
    let all_digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    if !all_digits(p_str) || !all_digits(g_str) || !all_digits(r_str) {
        return false;
    }
    let (Ok(p), Ok(g), Ok(r)) = (
        p_str.parse::<u32>(),
        g_str.parse::<u32>(),
        r_str.parse::<u32>(),
    ) else {
        return false;
    };
    (1..=MAX_WORKLOAD_TOKENS).contains(&p)
        && (1..=MAX_WORKLOAD_TOKENS).contains(&g)
        && (1..=MAX_WORKLOAD_REPS).contains(&r)
}

fn parse_internal_workload_signature(raw: &str) -> Option<(u32, u32, u32)> {
    let mut p = None;
    let mut g = None;
    let mut r = None;
    for part in raw.split(':') {
        if let Some(v) = part.strip_prefix("p=") {
            p = v.parse::<u32>().ok();
        } else if let Some(v) = part.strip_prefix("n=") {
            g = v.parse::<u32>().ok();
        } else if let Some(v) = part.strip_prefix("r=") {
            r = v.parse::<u32>().ok();
        }
    }
    let (p, g, r) = (p?, g?, r?);
    if (1..=MAX_WORKLOAD_TOKENS).contains(&p)
        && (1..=MAX_WORKLOAD_TOKENS).contains(&g)
        && (1..=MAX_WORKLOAD_REPS).contains(&r)
    {
        Some((p, g, r))
    } else {
        None
    }
}

fn derive_safe_model_name(model: &ModelInfo) -> String {
    if let Some(name) = model
        .metadata
        .name
        .as_deref()
        .and_then(|n| sanitize_safe_text(n, MAX_MODEL_NAME_LEN))
    {
        return name;
    }
    if let Some(basename) = model
        .path
        .split(['/', '\\'])
        .rfind(|seg| !seg.trim().is_empty())
    {
        let stripped = basename
            .strip_suffix(".gguf")
            .or_else(|| basename.strip_suffix(".GGUF"))
            .unwrap_or(basename);
        let stripped_ci = if stripped.len() == basename.len() && basename.len() > 5 {
            let tail = &basename[basename.len() - 5..];
            if tail.eq_ignore_ascii_case(".gguf") {
                &basename[..basename.len() - 5]
            } else {
                basename
            }
        } else {
            stripped
        };
        if let Some(clean) = sanitize_safe_text(stripped_ci, MAX_MODEL_NAME_LEN) {
            return clean;
        }
    }
    if let Some(arch) = sanitize_safe_text(&model.metadata.architecture, MAX_MODEL_NAME_LEN) {
        return arch;
    }
    "unknown-model".to_owned()
}

fn round_two_decimals(val: f64) -> f64 {
    (val * 100.0).round() / 100.0
}

fn round_two_decimals_positive(val: f64) -> f64 {
    if val.is_finite() && val > 0.0 {
        round_two_decimals(val).max(0.01)
    } else {
        val
    }
}

fn validate_tps(val: f64, field: &str, max: f64) -> Result<(), CoreError> {
    if !val.is_finite() || val <= 0.0 || val > max {
        return Err(CoreError::Validation(format!(
            "bench report field '{field}' must be finite and in (0, {max}], got {val}"
        )));
    }
    Ok(())
}

fn validate_catalog_range(
    catalog: &ParamCatalog,
    param_id: &str,
    value: i64,
) -> Result<(), CoreError> {
    if let Some(spec) = catalog.get(param_id)
        && let Some(range) = &spec.range
        && (value < range.min || value > range.max)
    {
        return Err(CoreError::Validation(format!(
            "shareable bench config '{param_id}' must be within {}..={}, got {value}",
            range.min, range.max
        )));
    }
    Ok(())
}

fn push_unique_adjustment(adjustments: &mut Vec<String>, msg: impl Into<String>) {
    let msg = msg.into();
    if !adjustments.iter().any(|existing| existing == &msg) {
        adjustments.push(msg);
    }
}

fn flags_support_param(sf: &SupportedFlags, catalog: &ParamCatalog, param_id: &str) -> bool {
    let Some(spec) = catalog.get(param_id) else {
        return false;
    };
    spec.aliases.iter().any(|alias| sf.supports(alias))
}

impl ShareableBenchConfig {
    /// Extracts the closed whitelist of shareable performance fields from an [`EngineConfig`].
    pub fn from_engine_config(config: &EngineConfig) -> Self {
        Self {
            threads: config.threads,
            gpu_layers: config.gpu_layers,
            ctx_size: config.ctx_size,
            batch_size: config.batch_size,
            ubatch_size: config.ubatch_size,
            flash_attn: config.flash_attn,
            cache_type_k: config.cache_type_k,
            cache_type_v: config.cache_type_v,
            no_mmap: config.no_mmap,
            mlock: config.mlock,
            no_op_offload: config.no_op_offload,
            cpu_moe: config.cpu_moe,
            n_cpu_moe: config.n_cpu_moe,
        }
    }

    /// Validates numeric fields against [`ParamCatalog`] ranges and batch/ubatch ordering.
    pub fn validate(&self) -> Result<(), CoreError> {
        let catalog = ParamCatalog::default_catalog();
        if let Some(threads) = self.threads {
            validate_catalog_range(catalog, "threads", i64::from(threads))?;
        }
        if let Some(gpu_layers) = self.gpu_layers {
            validate_catalog_range(catalog, "gpu_layers", i64::from(gpu_layers))?;
        }
        if let Some(ctx_size) = self.ctx_size {
            validate_catalog_range(catalog, "ctx_size", i64::from(ctx_size))?;
        }
        if let Some(batch_size) = self.batch_size {
            validate_catalog_range(catalog, "batch_size", i64::from(batch_size))?;
        }
        if let Some(ubatch_size) = self.ubatch_size {
            validate_catalog_range(catalog, "ubatch_size", i64::from(ubatch_size))?;
        }
        if let Some(n_cpu_moe) = self.n_cpu_moe {
            validate_catalog_range(catalog, "n_cpu_moe", i64::from(n_cpu_moe))?;
        }
        if let (Some(batch), Some(ubatch)) = (self.batch_size, self.ubatch_size)
            && ubatch > batch
        {
            return Err(CoreError::Validation(format!(
                "shareable bench config ubatch_size ({ubatch}) must not exceed batch_size ({batch})"
            )));
        }
        Ok(())
    }

    /// Resolves this shareable config into a safe local [`EngineConfig`] tailored for the host
    /// hardware, model metadata, and binary flags, recording every adjustment made.
    pub fn resolve_for_local_model(
        &self,
        hardware: &HardwareFingerprint,
        model: &ModelInfo,
        supported_flags: Option<&SupportedFlags>,
        bench_backends: &[String],
        host: &str,
        port: u16,
    ) -> Result<SeedConfigResolution, CoreError> {
        self.validate()?;

        let mut cfg = EngineConfig {
            schema: crate::engine_config::ENGINE_CONFIG_SCHEMA_V1.to_owned(),
            model_path: model.path.clone(),
            host: host.to_owned(),
            port,
            threads: self.threads,
            gpu_layers: self.gpu_layers,
            ctx_size: self.ctx_size,
            batch_size: self.batch_size,
            ubatch_size: self.ubatch_size,
            flash_attn: self.flash_attn,
            cache_type_k: self.cache_type_k,
            cache_type_v: self.cache_type_v,
            no_mmap: self.no_mmap,
            mlock: self.mlock,
            no_op_offload: self.no_op_offload,
            cpu_moe: self.cpu_moe,
            n_cpu_moe: self.n_cpu_moe,
            override_tensors: Vec::new(),
            metrics: false,
        };
        let mut adjustments = Vec::new();
        let catalog = ParamCatalog::default_catalog();

        if let Some(sf) = supported_flags {
            let has_load_mode = flags_support_param(sf, catalog, "load_mode");
            if cfg.threads.is_some() && !flags_support_param(sf, catalog, "threads") {
                cfg.threads = None;
                push_unique_adjustment(
                    &mut adjustments,
                    "Removed threads because the local llama.cpp build does not advertise it.",
                );
            }
            if cfg.gpu_layers.is_some() && !flags_support_param(sf, catalog, "gpu_layers") {
                cfg.gpu_layers = None;
                push_unique_adjustment(
                    &mut adjustments,
                    "Removed gpu_layers because the local llama.cpp build does not advertise it.",
                );
            }
            if cfg.ctx_size.is_some() && !flags_support_param(sf, catalog, "ctx_size") {
                cfg.ctx_size = None;
                push_unique_adjustment(
                    &mut adjustments,
                    "Removed ctx_size because the local llama.cpp build does not advertise it.",
                );
            }
            if cfg.batch_size.is_some() && !flags_support_param(sf, catalog, "batch_size") {
                cfg.batch_size = None;
                push_unique_adjustment(
                    &mut adjustments,
                    "Removed batch_size because the local llama.cpp build does not advertise it.",
                );
            }
            if cfg.ubatch_size.is_some() && !flags_support_param(sf, catalog, "ubatch_size") {
                cfg.ubatch_size = None;
                push_unique_adjustment(
                    &mut adjustments,
                    "Removed ubatch_size because the local llama.cpp build does not advertise it.",
                );
            }
            if let Some(fa) = cfg.flash_attn {
                if !flags_support_param(sf, catalog, "flash_attn") {
                    cfg.flash_attn = None;
                    push_unique_adjustment(
                        &mut adjustments,
                        "Removed flash_attn because the local llama.cpp build does not advertise it.",
                    );
                } else if sf.flash_attn_style == FlashAttnFlagStyle::BooleanFlag
                    && fa != FlashAttnMode::On
                {
                    cfg.flash_attn = None;
                    push_unique_adjustment(
                        &mut adjustments,
                        "Removed flash_attn mode because the local build only supports boolean -fa.",
                    );
                }
            }
            if cfg.cache_type_k.is_some() && !flags_support_param(sf, catalog, "cache_type_k") {
                cfg.cache_type_k = None;
                push_unique_adjustment(
                    &mut adjustments,
                    "Removed cache_type_k because the local llama.cpp build does not advertise it.",
                );
            }
            if cfg.cache_type_v.is_some() && !flags_support_param(sf, catalog, "cache_type_v") {
                cfg.cache_type_v = None;
                push_unique_adjustment(
                    &mut adjustments,
                    "Removed cache_type_v because the local llama.cpp build does not advertise it.",
                );
            }
            if cfg.no_mmap && !flags_support_param(sf, catalog, "no_mmap") && !has_load_mode {
                cfg.no_mmap = false;
                push_unique_adjustment(
                    &mut adjustments,
                    "Disabled no_mmap because the local llama.cpp build lacks --no-mmap and -lm.",
                );
            }
            if cfg.mlock && !flags_support_param(sf, catalog, "mlock") && !has_load_mode {
                cfg.mlock = false;
                push_unique_adjustment(
                    &mut adjustments,
                    "Disabled mlock because the local llama.cpp build lacks --mlock and -lm.",
                );
            }
            if cfg.no_op_offload && !flags_support_param(sf, catalog, "no_op_offload") {
                cfg.no_op_offload = false;
                push_unique_adjustment(
                    &mut adjustments,
                    "Disabled no_op_offload because the local llama.cpp build does not advertise it.",
                );
            }
            if cfg.cpu_moe
                && !flags_support_param(sf, catalog, "cpu_moe")
                && !flags_support_param(sf, catalog, "n_cpu_moe")
            {
                cfg.cpu_moe = false;
                push_unique_adjustment(
                    &mut adjustments,
                    "Disabled cpu_moe because the local llama.cpp build lacks --cpu-moe and --n-cpu-moe.",
                );
            }
            if cfg.n_cpu_moe.is_some() && !flags_support_param(sf, catalog, "n_cpu_moe") {
                cfg.n_cpu_moe = None;
                push_unique_adjustment(
                    &mut adjustments,
                    "Removed n_cpu_moe because the local llama.cpp build does not advertise it.",
                );
            }
        }

        if let Some(logical) = hardware.cpu.logical_cores.as_option().copied()
            && logical > 0
            && let Ok(max_threads) = u32::try_from(logical)
            && let Some(old_t) = cfg.threads
            && old_t > max_threads
        {
            cfg.threads = Some(max_threads);
            push_unique_adjustment(
                &mut adjustments,
                format!(
                    "Clamped threads from {old_t} to {max_threads} to match local logical cores."
                ),
            );
        }

        if !model.metadata.is_moe() {
            if cfg.cpu_moe {
                cfg.cpu_moe = false;
                push_unique_adjustment(
                    &mut adjustments,
                    "Disabled cpu_moe because the local model is not Mixture-of-Experts.",
                );
            }
            if cfg.n_cpu_moe.take().is_some() {
                push_unique_adjustment(
                    &mut adjustments,
                    "Removed n_cpu_moe because the local model is not Mixture-of-Experts.",
                );
            }
        } else if model.metadata.n_layer > 0
            && let Some(old_ncmoe) = cfg.n_cpu_moe
            && old_ncmoe > model.metadata.n_layer
        {
            cfg.n_cpu_moe = Some(model.metadata.n_layer);
            push_unique_adjustment(
                &mut adjustments,
                format!(
                    "Clamped n_cpu_moe from {old_ncmoe} to {} to match local model layers.",
                    model.metadata.n_layer
                ),
            );
        }

        let has_gpu_backend = bench_backends
            .iter()
            .any(|b| !b.eq_ignore_ascii_case("cpu"))
            || hardware.gpus.iter().any(|g| {
                g.backend
                    .as_option()
                    .is_some_and(|b| !b.eq_ignore_ascii_case("cpu"))
            })
            || hardware.best_dedicated_gpu().is_some()
            || hardware.best_integrated_gpu().is_some();

        if !has_gpu_backend
            && let Some(old_ngl) = cfg.gpu_layers
            && old_ngl > 0
        {
            cfg.gpu_layers = Some(0);
            push_unique_adjustment(
                &mut adjustments,
                format!(
                    "Reduced gpu_layers from {old_ngl} to 0 because no local GPU backend is available."
                ),
            );
        }
        if model.metadata.n_layer > 0
            && let Some(old_ngl) = cfg.gpu_layers
            && old_ngl > model.metadata.n_layer
        {
            cfg.gpu_layers = Some(model.metadata.n_layer);
            push_unique_adjustment(
                &mut adjustments,
                format!(
                    "Clamped gpu_layers from {old_ngl} to {} to match local model layers.",
                    model.metadata.n_layer
                ),
            );
        }

        let model_max_ctx = model.metadata.context_length;
        if model_max_ctx > 0 && model_max_ctx < MIN_CATALOG_CTX_SIZE {
            if cfg.ctx_size.take().is_some() {
                push_unique_adjustment(
                    &mut adjustments,
                    format!(
                        "Cleared ctx_size because the local model trained context ({model_max_ctx}) is below {MIN_CATALOG_CTX_SIZE}."
                    ),
                );
            }
        } else if model_max_ctx >= MIN_CATALOG_CTX_SIZE
            && let Some(old_ctx) = cfg.ctx_size
            && old_ctx > model_max_ctx
        {
            cfg.ctx_size = Some(model_max_ctx);
            push_unique_adjustment(
                &mut adjustments,
                format!(
                    "Clamped ctx_size from {old_ctx} to {model_max_ctx} to match local model trained context."
                ),
            );
        }

        let kv_type = cfg.cache_type_k.unwrap_or(KvCacheType::F16);
        let auto_plan = plan_memory(
            hardware,
            model,
            &PlanRequest {
                target_ctx: cfg.ctx_size,
                kv_cache_type: kv_type,
                goal: None,
            },
        );
        if let Some(safe_ngl) = auto_plan.recommendations.suggested_gpu_layers
            && let Some(old_ngl) = cfg.gpu_layers
            && old_ngl > safe_ngl
        {
            cfg.gpu_layers = Some(safe_ngl);
            push_unique_adjustment(
                &mut adjustments,
                format!(
                    "Reduced gpu_layers from {old_ngl} to {safe_ngl} to fit local VRAM budget."
                ),
            );
        }

        let mut local_plan = plan_memory_with_overrides(
            hardware,
            model,
            &PlanRequest {
                target_ctx: cfg.ctx_size,
                kv_cache_type: kv_type,
                goal: None,
            },
            cfg.gpu_layers,
            Some(cfg.cpu_moe),
        );

        if !local_plan.fits && local_plan.max_context_tokens >= MIN_CATALOG_CTX_SIZE {
            let safe_ctx = local_plan
                .max_context_tokens
                .min(model_max_ctx.max(MIN_CATALOG_CTX_SIZE));
            if let Some(old_ctx) = cfg.ctx_size
                && old_ctx > safe_ctx
            {
                cfg.ctx_size = Some(safe_ctx);
                push_unique_adjustment(
                    &mut adjustments,
                    format!(
                        "Reduced ctx_size from {old_ctx} to {safe_ctx} to fit local memory budget."
                    ),
                );
                local_plan = plan_memory_with_overrides(
                    hardware,
                    model,
                    &PlanRequest {
                        target_ctx: cfg.ctx_size,
                        kv_cache_type: kv_type,
                        goal: None,
                    },
                    cfg.gpu_layers,
                    Some(cfg.cpu_moe),
                );
            }
        }

        if let Some(ctx) = cfg.ctx_size {
            if let Some(old_b) = cfg.batch_size
                && old_b > ctx
            {
                cfg.batch_size = Some(ctx);
                push_unique_adjustment(
                    &mut adjustments,
                    format!("Clamped batch_size from {old_b} to {ctx} to stay within ctx_size."),
                );
            }
            if let Some(old_ub) = cfg.ubatch_size
                && old_ub > ctx
            {
                cfg.ubatch_size = Some(ctx);
                push_unique_adjustment(
                    &mut adjustments,
                    format!("Clamped ubatch_size from {old_ub} to {ctx} to stay within ctx_size."),
                );
            }
        }
        if let (Some(batch), Some(ubatch)) = (cfg.batch_size, cfg.ubatch_size)
            && ubatch > batch
        {
            cfg.ubatch_size = Some(batch);
            push_unique_adjustment(
                &mut adjustments,
                format!("Clamped ubatch_size from {ubatch} to {batch} to stay within batch_size."),
            );
        }

        if cfg.mlock && !local_plan.recommendations.suggested_mlock {
            cfg.mlock = false;
            push_unique_adjustment(
                &mut adjustments,
                "Disabled mlock because local available RAM headroom is insufficient.",
            );
        }
        if !local_plan.fits {
            push_unique_adjustment(
                &mut adjustments,
                "Local memory budget is tight or exceeded even after adjustments; llama-bench will validate safely.",
            );
        }

        cfg.validate()?;
        Ok(SeedConfigResolution {
            config: cfg,
            adjustments,
        })
    }
}

impl BenchReportV1 {
    /// Builds a validated community benchmark report from a completed [`TunerReport`].
    ///
    /// Rejects incomplete or budget-exhausted runs by default so partial measurements
    /// do not pollute community benchmarks.
    pub fn from_tuner_report(
        report: &TunerReport,
        hardware: &HardwareFingerprint,
        model: &ModelInfo,
        speedia_version: &str,
        created_at_utc: &str,
    ) -> Result<Self, CoreError> {
        Self::from_tuner_report_with_options(
            report,
            hardware,
            model,
            speedia_version,
            created_at_utc,
            false,
        )
    }

    /// Builds a validated benchmark report with explicit control over allowing partial runs.
    pub fn from_tuner_report_with_options(
        report: &TunerReport,
        hardware: &HardwareFingerprint,
        model: &ModelInfo,
        speedia_version: &str,
        created_at_utc: &str,
        allow_partial: bool,
    ) -> Result<Self, CoreError> {
        if !allow_partial && (!report.completed || report.budget_exhausted) {
            return Err(CoreError::Validation(
                "cannot export an incomplete benchmark report; finish the run with --resume first"
                    .to_owned(),
            ));
        }

        let mut profile = HwProfileV1::from_hardware(hardware)?;
        profile.cpu_model = profile
            .cpu_model
            .as_deref()
            .and_then(|raw| sanitize_safe_text(raw, MAX_CPU_MODEL_LENGTH));

        let os_family_lower = hardware.os.family.trim().to_ascii_lowercase();
        let os_family = match os_family_lower.as_str() {
            "windows" | "linux" | "macos" => os_family_lower,
            _ => "other".to_owned(),
        };

        let cpu_arch_raw = hardware.cpu.arch.trim().to_ascii_lowercase();
        let cpu_arch = if is_valid_cpu_arch(&cpu_arch_raw) {
            cpu_arch_raw
        } else {
            "unknown".to_owned()
        };

        let ram_speed_mts = hardware
            .ram
            .speed_mts
            .as_option()
            .copied()
            .filter(|&v| (MIN_RAM_SPEED_MTS..=MAX_RAM_SPEED_MTS).contains(&v));
        let ram_channels = hardware
            .ram
            .channels
            .as_option()
            .copied()
            .filter(|&v| (MIN_RAM_CHANNELS..=MAX_RAM_CHANNELS).contains(&v));

        let primary_gpu = hardware
            .best_dedicated_gpu()
            .or_else(|| hardware.best_integrated_gpu())
            .or_else(|| hardware.gpus.first());

        let gpu_name = primary_gpu.and_then(|g| sanitize_safe_text(&g.name, MAX_GPU_NAME_LEN));

        let mut backends: Vec<String> = report
            .cache_key
            .engine_backends
            .iter()
            .map(|b| b.trim().to_ascii_lowercase())
            .filter(|b| is_valid_backend_name(b))
            .collect();
        backends.sort();
        backends.dedup();
        backends.truncate(MAX_BACKENDS);

        let gpu_backend = primary_gpu
            .and_then(|g| g.backend.as_option())
            .map(|b| b.trim().to_ascii_lowercase())
            .filter(|b| is_valid_backend_name(b))
            .or_else(|| {
                backends
                    .iter()
                    .find(|b| !b.eq_ignore_ascii_case("cpu"))
                    .cloned()
            });

        let hardware_hash = if is_lower_hex_64(&report.cache_key.hardware_hash) {
            report.cache_key.hardware_hash.clone()
        } else {
            compute_hardware_hash(hardware)
        };

        let model_fast_hash = model.fast_hash.trim().to_ascii_lowercase();
        let model_name = derive_safe_model_name(model);
        let architecture = sanitize_safe_text(&model.metadata.architecture, MAX_ARCH_LEN)
            .unwrap_or_else(|| "unknown".to_owned());
        let size_label = model
            .metadata
            .size_label
            .as_deref()
            .and_then(|s| sanitize_safe_text(s, MAX_SIZE_LABEL_LEN));
        let quantization = sanitize_safe_text(
            &model.metadata.quantization.display_name(),
            MAX_QUANTIZATION_LEN,
        )
        .unwrap_or_else(|| "Unknown".to_owned());
        let is_moe = model.metadata.is_moe();
        let expert_count = if is_moe {
            model
                .metadata
                .expert_count
                .filter(|&c| c > 1 && c <= MAX_EXPERT_COUNT)
        } else {
            None
        };
        let expert_used_count = if is_moe {
            model
                .metadata
                .expert_used_count
                .filter(|&u| (1..=MAX_EXPERT_COUNT).contains(&u))
                .map(|u| expert_count.map_or(u, |c| u.min(c)))
        } else {
            None
        };

        let engine_version = report
            .engine_version
            .as_deref()
            .or(Some(report.cache_key.engine_version.as_str()))
            .and_then(|v| sanitize_safe_text(v, MAX_ENGINE_VERSION_LEN))
            .unwrap_or_else(|| "unknown".to_owned());

        let (wp, wg, wr) = parse_internal_workload_signature(&report.cache_key.workload_signature)
            .or_else(|| {
                report.trials.iter().find_map(|t| {
                    t.measurement
                        .as_ref()
                        .filter(|m| m.n_prompt > 0 && m.n_gen > 0 && m.repetitions > 0)
                        .map(|m| (m.n_prompt, m.n_gen, m.repetitions))
                })
            })
            .unwrap_or(if report.extended_thermal_test {
                (1024, 256, 3)
            } else {
                (512, 128, 3)
            });
        let workload_signature = format!("p{wp}_g{wg}_r{wr}");

        let (defaults_pp_tps, defaults_tg_tps) =
            match (report.defaults_pp_tps, report.defaults_tg_tps) {
                (Some(pp), Some(tg)) => (
                    Some(round_two_decimals_positive(pp)),
                    Some(round_two_decimals_positive(tg)),
                ),
                _ => (None, None),
            };
        let heuristic_pp_tps = round_two_decimals_positive(report.baseline_pp_tps);
        let heuristic_tg_tps = round_two_decimals_positive(report.baseline_tg_tps);
        let chosen_pp_tps = round_two_decimals_positive(report.chosen_pp_tps);
        let chosen_tg_tps = round_two_decimals_positive(report.chosen_tg_tps);

        // Compute deltas from rounded speeds so exported reports always satisfy ±0.5 pp coherence.
        let tg_delta_vs_defaults_percent = defaults_tg_tps
            .map(|def_tg| round_two_decimals(((chosen_tg_tps - def_tg) / def_tg) * 100.0));
        let pp_delta_vs_defaults_percent = defaults_pp_tps
            .map(|def_pp| round_two_decimals(((chosen_pp_tps - def_pp) / def_pp) * 100.0));
        let defaults_were_already_best =
            defaults_tg_tps.is_some() && report.defaults_were_already_best;
        let heuristic_was_already_best =
            !defaults_were_already_best && report.heuristic_was_already_best;

        let out = Self {
            schema: BENCH_REPORT_SCHEMA_ID.to_owned(),
            schema_version: BENCH_REPORT_SCHEMA_VERSION,
            speedia_version: speedia_version.trim().to_owned(),
            created_at_utc: created_at_utc.trim().to_owned(),
            hardware: BenchHardwareSummary {
                profile,
                os_family,
                cpu_arch,
                ram_speed_mts,
                ram_channels,
                gpu_name,
                gpu_backend,
                power_state: BenchPowerState::from(report.power_state),
                hardware_hash,
            },
            model: BenchModelSummary {
                model_fast_hash,
                name: model_name,
                architecture,
                size_label,
                quantization,
                file_size_bytes: model.file_size_bytes,
                is_moe,
                expert_count,
                expert_used_count,
            },
            engine: BenchEngineSummary {
                kind: BenchEngineKind::LlamaCpp,
                version: engine_version,
                backends,
            },
            workload: BenchWorkloadSummary {
                goal: report.selected_goal,
                workload_signature,
                allow_kv_quality_loss: report.cache_key.allow_kv_quality_loss,
                extended_thermal_test: report.extended_thermal_test,
                completed: report.completed && !report.budget_exhausted,
                throttling_detected: report.throttling_detected,
            },
            results: BenchResultsSummary {
                defaults_pp_tps,
                defaults_tg_tps,
                heuristic_pp_tps,
                heuristic_tg_tps,
                chosen_pp_tps,
                chosen_tg_tps,
                tg_delta_vs_defaults_percent,
                pp_delta_vs_defaults_percent,
                defaults_were_already_best,
                heuristic_was_already_best,
            },
            winning_config: ShareableBenchConfig::from_engine_config(&report.chosen_config),
        };
        out.validate()?;
        Ok(out)
    }

    /// Validates all contract invariants, anti-PII/anti-path rules, ranges, and delta coherence.
    pub fn validate(&self) -> Result<(), CoreError> {
        if self.schema != BENCH_REPORT_SCHEMA_ID {
            return Err(CoreError::InvalidSchema {
                expected: BENCH_REPORT_SCHEMA_ID.to_owned(),
                found: self.schema.clone(),
            });
        }
        if self.schema_version != BENCH_REPORT_SCHEMA_VERSION {
            return Err(CoreError::Validation(format!(
                "bench report schemaVersion must be {BENCH_REPORT_SCHEMA_VERSION}, got {}",
                self.schema_version
            )));
        }
        if !is_valid_speedia_version(&self.speedia_version) {
            return Err(CoreError::Validation(format!(
                "bench report speediaVersion '{}' is invalid",
                self.speedia_version
            )));
        }
        if !is_valid_utc_date(&self.created_at_utc) {
            return Err(CoreError::Validation(format!(
                "bench report createdAtUtc '{}' must be a valid YYYY-MM-DD UTC date",
                self.created_at_utc
            )));
        }

        // Hardware
        self.hardware.profile.validate()?;
        if let Some(ref cpu_model) = self.hardware.profile.cpu_model {
            validate_safe_text(cpu_model, "hardware.profile.cpuModel", MAX_CPU_MODEL_LENGTH)?;
        }
        if !matches!(
            self.hardware.os_family.as_str(),
            "windows" | "linux" | "macos" | "other"
        ) {
            return Err(CoreError::Validation(format!(
                "bench report hardware.osFamily '{}' must be one of windows|linux|macos|other",
                self.hardware.os_family
            )));
        }
        if !is_valid_cpu_arch(&self.hardware.cpu_arch) {
            return Err(CoreError::Validation(format!(
                "bench report hardware.cpuArch '{}' is invalid",
                self.hardware.cpu_arch
            )));
        }
        if let Some(speed) = self.hardware.ram_speed_mts
            && !(MIN_RAM_SPEED_MTS..=MAX_RAM_SPEED_MTS).contains(&speed)
        {
            return Err(CoreError::Validation(format!(
                "bench report hardware.ramSpeedMts must be in {MIN_RAM_SPEED_MTS}..={MAX_RAM_SPEED_MTS}, got {speed}"
            )));
        }
        if let Some(ch) = self.hardware.ram_channels
            && !(MIN_RAM_CHANNELS..=MAX_RAM_CHANNELS).contains(&ch)
        {
            return Err(CoreError::Validation(format!(
                "bench report hardware.ramChannels must be in {MIN_RAM_CHANNELS}..={MAX_RAM_CHANNELS}, got {ch}"
            )));
        }
        if let Some(ref gpu_name) = self.hardware.gpu_name {
            validate_safe_text(gpu_name, "hardware.gpuName", MAX_GPU_NAME_LEN)?;
        }
        if let Some(ref gpu_backend) = self.hardware.gpu_backend
            && !is_valid_backend_name(gpu_backend)
        {
            return Err(CoreError::Validation(format!(
                "bench report hardware.gpuBackend '{gpu_backend}' is invalid"
            )));
        }
        if !is_lower_hex_64(&self.hardware.hardware_hash) {
            return Err(CoreError::Validation(
                "bench report hardware.hardwareHash must be 64 lowercase hex characters".to_owned(),
            ));
        }

        // Model
        if !is_lower_hex_64(&self.model.model_fast_hash) {
            return Err(CoreError::Validation(
                "bench report model.modelFastHash must be 64 lowercase hex characters".to_owned(),
            ));
        }
        validate_safe_text(&self.model.name, "model.name", MAX_MODEL_NAME_LEN)?;
        validate_safe_text(&self.model.architecture, "model.architecture", MAX_ARCH_LEN)?;
        if let Some(ref size_label) = self.model.size_label {
            validate_safe_text(size_label, "model.sizeLabel", MAX_SIZE_LABEL_LEN)?;
        }
        validate_safe_text(
            &self.model.quantization,
            "model.quantization",
            MAX_QUANTIZATION_LEN,
        )?;
        if self.model.file_size_bytes == 0 || self.model.file_size_bytes > MAX_MODEL_FILE_SIZE_BYTES
        {
            return Err(CoreError::Validation(format!(
                "bench report model.fileSizeBytes must be in 1..={MAX_MODEL_FILE_SIZE_BYTES}"
            )));
        }
        if let Some(count) = self.model.expert_count {
            if !(1..=MAX_EXPERT_COUNT).contains(&count) {
                return Err(CoreError::Validation(format!(
                    "bench report model.expertCount must be in 1..={MAX_EXPERT_COUNT}"
                )));
            }
            if self.model.is_moe && count <= 1 {
                return Err(CoreError::Validation(
                    "bench report model.expertCount must be > 1 when isMoe is true".to_owned(),
                ));
            }
            if !self.model.is_moe && count > 1 {
                return Err(CoreError::Validation(
                    "bench report model.expertCount must be <= 1 when isMoe is false".to_owned(),
                ));
            }
        }
        if let Some(used) = self.model.expert_used_count {
            if !(1..=MAX_EXPERT_COUNT).contains(&used) {
                return Err(CoreError::Validation(format!(
                    "bench report model.expertUsedCount must be in 1..={MAX_EXPERT_COUNT}"
                )));
            }
            if let Some(count) = self.model.expert_count
                && used > count
            {
                return Err(CoreError::Validation(
                    "bench report model.expertUsedCount must not exceed expertCount".to_owned(),
                ));
            }
        }

        // Engine
        validate_safe_text(
            &self.engine.version,
            "engine.version",
            MAX_ENGINE_VERSION_LEN,
        )?;
        if self.engine.backends.len() > MAX_BACKENDS {
            return Err(CoreError::Validation(format!(
                "bench report engine.backends must contain at most {MAX_BACKENDS} items"
            )));
        }
        for backend in &self.engine.backends {
            if !is_valid_backend_name(backend) {
                return Err(CoreError::Validation(format!(
                    "bench report engine.backends contains invalid value '{backend}'"
                )));
            }
        }

        // Workload
        if !is_valid_workload_signature(&self.workload.workload_signature) {
            return Err(CoreError::Validation(format!(
                "bench report workload.workloadSignature '{}' must match p<N>_g<N>_r<N>",
                self.workload.workload_signature
            )));
        }

        // Results
        if self.results.defaults_pp_tps.is_some() != self.results.defaults_tg_tps.is_some() {
            return Err(CoreError::Validation(
                "bench report defaultsPpTps and defaultsTgTps must both be present or both omitted"
                    .to_owned(),
            ));
        }
        if let Some(pp) = self.results.defaults_pp_tps {
            validate_tps(pp, "results.defaultsPpTps", MAX_PP_TPS)?;
        }
        if let Some(tg) = self.results.defaults_tg_tps {
            validate_tps(tg, "results.defaultsTgTps", MAX_TG_TPS)?;
        }
        validate_tps(
            self.results.heuristic_pp_tps,
            "results.heuristicPpTps",
            MAX_PP_TPS,
        )?;
        validate_tps(
            self.results.heuristic_tg_tps,
            "results.heuristicTgTps",
            MAX_TG_TPS,
        )?;
        validate_tps(
            self.results.chosen_pp_tps,
            "results.chosenPpTps",
            MAX_PP_TPS,
        )?;
        validate_tps(
            self.results.chosen_tg_tps,
            "results.chosenTgTps",
            MAX_TG_TPS,
        )?;

        if self.results.defaults_were_already_best && self.results.heuristic_was_already_best {
            return Err(CoreError::Validation(
                "defaultsWereAlreadyBest and heuristicWasAlreadyBest cannot both be true"
                    .to_owned(),
            ));
        }

        match (
            self.results.defaults_tg_tps,
            self.results.tg_delta_vs_defaults_percent,
        ) {
            (Some(def_tg), Some(delta)) => {
                if !delta.is_finite() {
                    return Err(CoreError::Validation(
                        "results.tgDeltaVsDefaultsPercent must be finite".to_owned(),
                    ));
                }
                let expected = ((self.results.chosen_tg_tps - def_tg) / def_tg) * 100.0;
                if (expected - delta).abs() > DELTA_COHERENCE_TOLERANCE_PP {
                    return Err(CoreError::Validation(format!(
                        "results.tgDeltaVsDefaultsPercent ({delta:.2}) does not match expected {expected:.2} (±{DELTA_COHERENCE_TOLERANCE_PP})"
                    )));
                }
            }
            (Some(_), None) => {
                return Err(CoreError::Validation(
                    "results.tgDeltaVsDefaultsPercent is required when defaultsTgTps is present"
                        .to_owned(),
                ));
            }
            (None, Some(_)) => {
                return Err(CoreError::Validation(
                    "results.tgDeltaVsDefaultsPercent must be omitted when defaultsTgTps is absent"
                        .to_owned(),
                ));
            }
            (None, None) => {}
        }

        match (
            self.results.defaults_pp_tps,
            self.results.pp_delta_vs_defaults_percent,
        ) {
            (Some(def_pp), Some(delta)) => {
                if !delta.is_finite() {
                    return Err(CoreError::Validation(
                        "results.ppDeltaVsDefaultsPercent must be finite".to_owned(),
                    ));
                }
                let expected = ((self.results.chosen_pp_tps - def_pp) / def_pp) * 100.0;
                if (expected - delta).abs() > DELTA_COHERENCE_TOLERANCE_PP {
                    return Err(CoreError::Validation(format!(
                        "results.ppDeltaVsDefaultsPercent ({delta:.2}) does not match expected {expected:.2} (±{DELTA_COHERENCE_TOLERANCE_PP})"
                    )));
                }
            }
            (Some(_), None) => {
                return Err(CoreError::Validation(
                    "results.ppDeltaVsDefaultsPercent is required when defaultsPpTps is present"
                        .to_owned(),
                ));
            }
            (None, Some(_)) => {
                return Err(CoreError::Validation(
                    "results.ppDeltaVsDefaultsPercent must be omitted when defaultsPpTps is absent"
                        .to_owned(),
                ));
            }
            (None, None) => {}
        }

        if self.results.defaults_tg_tps.is_none() && self.results.defaults_were_already_best {
            return Err(CoreError::Validation(
                "defaultsWereAlreadyBest cannot be true when defaults measurements are absent"
                    .to_owned(),
            ));
        }

        self.winning_config.validate()?;
        Ok(())
    }

    /// Serializes this report as pretty UTF-8 JSON while enforcing the 8192-byte cap.
    pub fn to_json_pretty(&self) -> Result<String, CoreError> {
        self.validate()?;
        let json = serde_json::to_string_pretty(self)?;
        if json.len() > MAX_BENCH_REPORT_BYTES {
            return Err(CoreError::Validation(format!(
                "serialized bench report exceeds {MAX_BENCH_REPORT_BYTES} bytes"
            )));
        }
        Ok(json)
    }

    /// Parses and strictly validates a `speedia.bench_report.v1` JSON document.
    ///
    /// Detects future schema versions (`schema_version > 1` or `speedia.bench_report.vN`)
    /// before strict deserialization to emit [`CoreError::NewerSchema`] (Decision D18).
    pub fn parse_json(raw: &str) -> Result<Self, CoreError> {
        if raw.trim().is_empty() {
            return Err(CoreError::Validation(
                "bench report JSON must not be empty".to_owned(),
            ));
        }
        if raw.len() > MAX_BENCH_REPORT_BYTES {
            return Err(CoreError::Validation(format!(
                "bench report exceeds maximum allowed size of {MAX_BENCH_REPORT_BYTES} bytes"
            )));
        }

        let value: serde_json::Value = serde_json::from_str(raw)?;
        let Some(obj) = value.as_object() else {
            return Err(CoreError::Validation(
                "bench report must be a JSON object".to_owned(),
            ));
        };

        if let Some(schema_val) = obj.get("schema").and_then(serde_json::Value::as_str) {
            if let Some(ver) = parse_schema_version(schema_val, "bench_report")
                && ver > BENCH_REPORT_SCHEMA_VERSION
            {
                return Err(CoreError::NewerSchema {
                    file_name: "bench_report".to_owned(),
                    expected: BENCH_REPORT_SCHEMA_ID.to_owned(),
                    found: schema_val.to_owned(),
                });
            }
            if schema_val != BENCH_REPORT_SCHEMA_ID {
                return Err(CoreError::InvalidSchema {
                    expected: BENCH_REPORT_SCHEMA_ID.to_owned(),
                    found: schema_val.to_owned(),
                });
            }
        } else {
            return Err(CoreError::InvalidSchema {
                expected: BENCH_REPORT_SCHEMA_ID.to_owned(),
                found: "<missing>".to_owned(),
            });
        }

        if let Some(version_val) = obj.get("schemaVersion") {
            match version_val.as_u64() {
                Some(v) if v > u64::from(BENCH_REPORT_SCHEMA_VERSION) => {
                    return Err(CoreError::NewerSchema {
                        file_name: "bench_report".to_owned(),
                        expected: BENCH_REPORT_SCHEMA_ID.to_owned(),
                        found: format!("speedia.bench_report.v{v}"),
                    });
                }
                Some(v) if v == u64::from(BENCH_REPORT_SCHEMA_VERSION) => {}
                _ => {
                    return Err(CoreError::Validation(format!(
                        "bench report schemaVersion must be {BENCH_REPORT_SCHEMA_VERSION}"
                    )));
                }
            }
        } else {
            return Err(CoreError::Validation(format!(
                "bench report schemaVersion must be {BENCH_REPORT_SCHEMA_VERSION}"
            )));
        }

        let report: Self = serde_json::from_str(raw)?;
        report.validate()?;
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gguf::{GgufMetadata, QuantizationType};
    use crate::hardware::{CpuInfo, Detected, GpuInfo, GpuKind, GpuSource, OsInfo, RamInfo};
    use crate::tuner::{BenchCacheKey, TUNER_REPORT_SCHEMA_V2};

    const GIB: u64 = 1024 * 1024 * 1024;

    const SPEC_EXAMPLE_JSON: &str = r#"{
  "schema": "speedia.bench_report.v1",
  "schemaVersion": 1,
  "speediaVersion": "0.2.3",
  "createdAtUtc": "2027-01-02",
  "hardware": {
    "profile": {
      "schema": "speedia-hw-profile",
      "schemaVersion": 1,
      "ramGb": 30.0,
      "ramType": "ddr4",
      "gpuMemoryType": "uma",
      "cpuVendor": "amd",
      "cpuCores": 6,
      "cpuModel": "AMD Ryzen 5 7530U"
    },
    "osFamily": "windows",
    "cpuArch": "x86_64",
    "ramSpeedMts": 3200,
    "ramChannels": 2,
    "gpuName": "AMD Radeon Graphics",
    "gpuBackend": "vulkan",
    "powerState": "ac",
    "hardwareHash": "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90"
  },
  "model": {
    "modelFastHash": "9f8e7d6c5b4a392817162534435261709f8e7d6c5b4a39281716253443526170",
    "name": "gpt-oss-20b",
    "architecture": "gptoss",
    "sizeLabel": "20B",
    "quantization": "MXFP4_MOE",
    "fileSizeBytes": 12109566496,
    "isMoe": true,
    "expertCount": 32,
    "expertUsedCount": 4
  },
  "engine": {
    "kind": "llama_cpp",
    "version": "b13091",
    "backends": ["vulkan"]
  },
  "workload": {
    "goal": "fast",
    "workloadSignature": "p512_g128_r3",
    "allowKvQualityLoss": false,
    "extendedThermalTest": false,
    "completed": true,
    "throttlingDetected": false
  },
  "results": {
    "defaultsPpTps": 81.2,
    "defaultsTgTps": 11.2,
    "heuristicPpTps": 79.1,
    "heuristicTgTps": 13.4,
    "chosenPpTps": 79.3,
    "chosenTgTps": 13.52,
    "tgDeltaVsDefaultsPercent": 20.71,
    "ppDeltaVsDefaultsPercent": -2.34,
    "defaultsWereAlreadyBest": false,
    "heuristicWasAlreadyBest": false
  },
  "winningConfig": {
    "threads": 6,
    "gpuLayers": 0,
    "ctxSize": 8192,
    "batchSize": 512,
    "ubatchSize": 512,
    "flashAttn": "on",
    "cacheTypeK": "f16",
    "cacheTypeV": "f16",
    "noMmap": false,
    "mlock": false,
    "noOpOffload": false,
    "cpuMoe": false,
    "nCpuMoe": null
  }
}"#;

    fn sample_igpu_hw() -> HardwareFingerprint {
        HardwareFingerprint {
            schema: crate::hardware::HARDWARE_SCHEMA_V1.to_owned(),
            cpu: CpuInfo {
                model: Detected::known("AMD Ryzen 5 7530U".to_owned()),
                arch: "x86_64".to_owned(),
                physical_cores: Detected::known(6),
                logical_cores: Detected::known(12),
                instruction_sets: vec!["avx2".to_owned()],
            },
            ram: RamInfo {
                total_bytes: Detected::known(30 * GIB),
                available_bytes: Detected::known(18 * GIB),
                speed_mts: Detected::known(3200),
                channels: Detected::known(2),
                memory_type: Detected::known("DDR4".to_owned()),
                module_count: Detected::known(2),
            },
            gpus: vec![GpuInfo {
                name: "AMD Radeon Graphics".to_owned(),
                vendor: Some("AMD".to_owned()),
                kind: GpuKind::Integrated,
                vram_total_bytes: Detected::known(2 * GIB),
                vram_free_bytes: Detected::unknown("n/a"),
                shared_memory_bytes: Detected::known(14 * GIB),
                backend: Detected::known("vulkan".to_owned()),
                engine_device_id: Some("Vulkan0".to_owned()),
                source: GpuSource::Merged,
            }],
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

    fn sample_dgpu_hw(ram_gib: u64, avail_gib: u64, vram_gib: u64) -> HardwareFingerprint {
        HardwareFingerprint {
            schema: crate::hardware::HARDWARE_SCHEMA_V1.to_owned(),
            cpu: CpuInfo {
                model: Detected::known("Intel Core i5-12400".to_owned()),
                arch: "x86_64".to_owned(),
                physical_cores: Detected::known(6),
                logical_cores: Detected::known(12),
                instruction_sets: vec!["avx2".to_owned()],
            },
            ram: RamInfo {
                total_bytes: Detected::known(ram_gib * GIB),
                available_bytes: Detected::known(avail_gib * GIB),
                speed_mts: Detected::known(3200),
                channels: Detected::known(2),
                memory_type: Detected::known("DDR4".to_owned()),
                module_count: Detected::known(2),
            },
            gpus: vec![GpuInfo {
                name: "NVIDIA GeForce RTX 3060".to_owned(),
                vendor: Some("NVIDIA".to_owned()),
                kind: GpuKind::Dedicated,
                vram_total_bytes: Detected::known(vram_gib * GIB),
                vram_free_bytes: Detected::known(vram_gib * GIB),
                shared_memory_bytes: Detected::unknown("n/a"),
                backend: Detected::known("cuda".to_owned()),
                engine_device_id: Some("CUDA0".to_owned()),
                source: GpuSource::Merged,
            }],
            gpu_detection_note: None,
            gpu_detection_note_code: None,
            os: OsInfo {
                family: "linux".to_owned(),
                name: Detected::known("Ubuntu".to_owned()),
                version: Detected::known("24.04".to_owned()),
            },
            power: Detected::known(PowerState::Ac),
        }
    }

    fn sample_model(
        name: Option<&str>,
        path: &str,
        file_size_bytes: u64,
        n_layer: u32,
        is_moe: bool,
    ) -> ModelInfo {
        ModelInfo {
            schema: crate::gguf::MODEL_SCHEMA_V1.to_owned(),
            path: path.to_owned(),
            file_size_bytes,
            fast_hash: "9f8e7d6c5b4a392817162534435261709f8e7d6c5b4a39281716253443526170"
                .to_owned(),
            metadata: GgufMetadata {
                version: 3,
                tensor_count: 255,
                metadata_kv_count: 20,
                architecture: if is_moe { "gptoss" } else { "llama" }.to_owned(),
                name: name.map(str::to_owned),
                size_label: Some(if is_moe { "20B" } else { "8B" }.to_owned()),
                general_type: Some("model".to_owned()),
                file_type: Some(if is_moe { 38 } else { 15 }),
                quantization: if is_moe {
                    QuantizationType::Mxfp4Moe
                } else {
                    QuantizationType::Q4KM
                },
                quantization_version: Some(2),
                n_layer,
                n_embd: 4096,
                n_head: 32,
                n_head_kv: 8,
                key_length: Some(128),
                value_length: Some(128),
                context_length: 32768,
                sliding_window: None,
                expert_count: is_moe.then_some(32),
                expert_used_count: is_moe.then_some(4),
                split_count: None,
                split_no: None,
            },
            split_files_found: None,
            split_files_missing: None,
        }
    }

    fn sample_tuner_report(
        hw: &HardwareFingerprint,
        model: &ModelInfo,
        completed: bool,
        budget_exhausted: bool,
    ) -> TunerReport {
        let mut chosen = EngineConfig::new(&model.path);
        chosen.host = "127.0.0.1".to_owned();
        chosen.port = 18080;
        chosen.threads = Some(6);
        chosen.gpu_layers = Some(0);
        chosen.ctx_size = Some(8192);
        chosen.batch_size = Some(512);
        chosen.ubatch_size = Some(512);
        chosen.flash_attn = Some(FlashAttnMode::On);
        chosen.cache_type_k = Some(KvCacheType::F16);
        chosen.cache_type_v = Some(KvCacheType::F16);
        chosen.override_tensors = vec![".ffn_.*_exps.=CPU".to_owned()];

        let key = BenchCacheKey::build_full(
            model,
            Some("b13091"),
            &["Vulkan".to_owned()],
            hw,
            false,
            Some(OptimizationGoal::Fast),
            None,
        );
        TunerReport {
            schema: TUNER_REPORT_SCHEMA_V2.to_owned(),
            cache_key_digest: key.digest(),
            cache_key: key,
            from_cache: false,
            completed,
            budget_exhausted,
            steps_done: Some(8),
            steps_total: Some(8),
            saved_to_cache: true,
            selected_goal: OptimizationGoal::Fast,
            model_name: "gpt-oss-20b".to_owned(),
            quantization: "MXFP4_MOE".to_owned(),
            engine_version: Some("b13091".to_owned()),
            power_state: Some(PowerState::Ac),
            extended_thermal_test: false,
            throttling_detected: false,
            elapsed_ms: 12_345,
            defaults_config: Some(EngineConfig::new(&model.path)),
            defaults_pp_tps: Some(81.234),
            defaults_tg_tps: Some(11.199),
            baseline_config: chosen.clone(),
            baseline_pp_tps: 79.104,
            baseline_tg_tps: 13.404,
            chosen_config: chosen,
            chosen_pp_tps: 79.301,
            chosen_tg_tps: 13.524,
            tg_improvement_percent: 20.76,
            pp_improvement_percent: -2.38,
            tg_delta_vs_defaults_percent: Some(20.76),
            pp_delta_vs_defaults_percent: Some(-2.38),
            tg_delta_vs_heuristic_percent: 0.9,
            pp_delta_vs_heuristic_percent: 0.25,
            defaults_were_already_best: false,
            heuristic_was_already_best: false,
            profiles: Vec::new(),
            trials: Vec::new(),
            alternatives: Vec::new(),
            warnings: vec!["C:\\Users\\secret\\file.gguf".to_owned()],
        }
    }

    #[test]
    fn spec_example_json_parses_and_round_trips() {
        let report = BenchReportV1::parse_json(SPEC_EXAMPLE_JSON).expect("spec payload parses");
        assert_eq!(report.schema, BENCH_REPORT_SCHEMA_ID);
        assert_eq!(report.schema_version, 1);
        assert_eq!(report.created_at_utc, "2027-01-02");
        assert_eq!(report.hardware.profile.ram_gb, 30.0);
        assert!(report.model.is_moe);
        assert_eq!(report.winning_config.n_cpu_moe, None);

        let reencoded = report.to_json_pretty().expect("serialize");
        assert!(reencoded.len() <= MAX_BENCH_REPORT_BYTES);
        assert!(reencoded.contains("\"nCpuMoe\": null"));
        let reparsed = BenchReportV1::parse_json(&reencoded).expect("reparse");
        assert_eq!(reparsed, report);
    }

    #[test]
    fn from_tuner_report_exports_clean_non_pii_payload_and_rejects_partial() {
        let hw = sample_igpu_hw();
        let model = sample_model(
            Some("gpt-oss-20b"),
            "C:\\Users\\alice\\Models\\gpt-oss-20b.gguf",
            12_109_566_496,
            24,
            true,
        );
        let tuner = sample_tuner_report(&hw, &model, true, false);
        let exported = BenchReportV1::from_tuner_report(&tuner, &hw, &model, "0.2.3", "2027-01-02")
            .expect("export completed report");
        let json = exported.to_json_pretty().expect("serialize exported");
        assert!(json.len() <= MAX_BENCH_REPORT_BYTES);
        assert!(!json.contains("modelPath"));
        assert!(!json.contains("model_path"));
        assert!(!json.contains("alice"));
        assert!(!json.contains("overrideTensors"));
        assert!(!json.contains("18080"));
        assert!(!json.contains("127.0.0.1"));
        assert!(!json.contains("secret"));
        assert_eq!(exported.results.defaults_tg_tps, Some(11.2));
        assert_eq!(exported.results.chosen_tg_tps, 13.52);

        let partial = sample_tuner_report(&hw, &model, false, true);
        assert!(
            BenchReportV1::from_tuner_report(&partial, &hw, &model, "0.2.3", "2027-01-02").is_err()
        );
        let allowed = BenchReportV1::from_tuner_report_with_options(
            &partial,
            &hw,
            &model,
            "0.2.3",
            "2027-01-02",
            true,
        )
        .expect("allow partial explicitly");
        assert!(!allowed.workload.completed);
    }

    #[test]
    fn slow_model_speeds_export_self_consistent_deltas() {
        let hw = sample_igpu_hw();
        let model = sample_model(
            Some("slow-model"),
            "/home/user/slow-model.gguf",
            8 * GIB,
            32,
            false,
        );
        let mut tuner = sample_tuner_report(&hw, &model, true, false);
        tuner.defaults_tg_tps = Some(0.124);
        tuner.defaults_pp_tps = Some(0.812);
        tuner.baseline_tg_tps = 0.130;
        tuner.baseline_pp_tps = 0.820;
        tuner.chosen_tg_tps = 0.136;
        tuner.chosen_pp_tps = 0.844;

        let exported = BenchReportV1::from_tuner_report(&tuner, &hw, &model, "0.2.3", "2027-01-02")
            .expect("slow model exports coherently");
        let json = exported.to_json_pretty().expect("serialize");
        BenchReportV1::parse_json(&json).expect("reparse passes coherence");
    }

    #[test]
    fn model_name_fallback_strips_directories_and_extension() {
        let hw = sample_igpu_hw();
        let model_win = sample_model(
            None,
            "C:\\Users\\alice\\Downloads\\My-Model-Q4_K_M.GGUF",
            4 * GIB,
            32,
            false,
        );
        let tuner = sample_tuner_report(&hw, &model_win, true, false);
        let rep = BenchReportV1::from_tuner_report(&tuner, &hw, &model_win, "0.2.3", "2027-01-02")
            .expect("export with win basename");
        assert_eq!(rep.model.name, "My-Model-Q4_K_M");

        let model_path_meta = sample_model(
            Some("/home/bob/secret.gguf"),
            "/home/bob/Clean-Model-8B.gguf",
            4 * GIB,
            32,
            false,
        );
        let tuner2 = sample_tuner_report(&hw, &model_path_meta, true, false);
        let rep2 =
            BenchReportV1::from_tuner_report(&tuner2, &hw, &model_path_meta, "0.2.3", "2027-01-02")
                .expect("export ignores path-like metadata name");
        assert_eq!(rep2.model.name, "Clean-Model-8B");
    }

    #[test]
    fn rejects_oversized_and_unknown_fields_and_newer_schema() {
        let huge = format!("{SPEC_EXAMPLE_JSON}{}", " ".repeat(MAX_BENCH_REPORT_BYTES));
        assert!(BenchReportV1::parse_json(&huge).is_err());

        for (target, replacement) in [
            (
                "\"schemaVersion\": 1,",
                "\"schemaVersion\": 1,\n  \"hostname\": \"my-pc\",",
            ),
            (
                "\"gpuBackend\": \"vulkan\",",
                "\"gpuBackend\": \"vulkan\",\n    \"serial\": \"ABC\",",
            ),
            (
                "\"cpuVendor\": \"amd\",",
                "\"cpuVendor\": \"amd\",\n      \"username\": \"alice\",",
            ),
            (
                "\"name\": \"gpt-oss-20b\",",
                "\"name\": \"gpt-oss-20b\",\n    \"modelPath\": \"m.gguf\",",
            ),
            (
                "\"nCpuMoe\": null",
                "\"nCpuMoe\": null,\n    \"overrideTensors\": []",
            ),
            (
                "\"nCpuMoe\": null",
                "\"nCpuMoe\": null,\n    \"host\": \"127.0.0.1\"",
            ),
            (
                "\"nCpuMoe\": null",
                "\"nCpuMoe\": null,\n    \"port\": 8080",
            ),
        ] {
            let mutated = SPEC_EXAMPLE_JSON.replace(target, replacement);
            assert!(
                BenchReportV1::parse_json(&mutated).is_err(),
                "expected unknown field rejection for replacement: {replacement}"
            );
        }

        // D18 future schema version detection (with unknown future fields)
        let future_by_schema = SPEC_EXAMPLE_JSON
            .replace("speedia.bench_report.v1", "speedia.bench_report.v2")
            .replace(
                "\"schemaVersion\": 1,",
                "\"schemaVersion\": 1,\n  \"futureField\": true,",
            );
        assert!(matches!(
            BenchReportV1::parse_json(&future_by_schema),
            Err(CoreError::NewerSchema { .. })
        ));

        let future_by_version = SPEC_EXAMPLE_JSON.replace(
            "\"schemaVersion\": 1,",
            "\"schemaVersion\": 2,\n  \"futureField\": true,",
        );
        assert!(matches!(
            BenchReportV1::parse_json(&future_by_version),
            Err(CoreError::NewerSchema { .. })
        ));
    }

    #[test]
    fn rejects_pii_paths_control_and_bidi_chars() {
        let bad_names = [
            "C:\\Users\\alice\\m.gguf",
            "D:/models/m.gguf",
            "\\\\server\\share\\m.gguf",
            "/Users/alice/m",
            "/home/bob/m",
            "~/models/m",
            "alice@example.com",
            "host 192.168.1.5",
            "bad\u{0007}name",
            "bad\nname",
            "bad\u{202E}name",
            "bad\u{2066}name",
        ];
        for bad in bad_names {
            let mut val: serde_json::Value =
                serde_json::from_str(SPEC_EXAMPLE_JSON).expect("parse base");
            val["model"]["name"] = serde_json::Value::String(bad.to_owned());
            let raw = serde_json::to_string(&val).expect("serialize");
            assert!(
                BenchReportV1::parse_json(&raw).is_err(),
                "expected rejection for model.name = {bad:?}"
            );
        }

        // Also ensure BiDi/path rejected inside hardware.profile.cpuModel
        for bad in ["Ryzen\u{202E}5", "/home/alice/cpu", "cpu 10.0.0.1"] {
            let mut val: serde_json::Value =
                serde_json::from_str(SPEC_EXAMPLE_JSON).expect("parse base");
            val["hardware"]["profile"]["cpuModel"] = serde_json::Value::String(bad.to_owned());
            let raw = serde_json::to_string(&val).expect("serialize");
            assert!(
                BenchReportV1::parse_json(&raw).is_err(),
                "expected rejection for cpuModel = {bad:?}"
            );
        }
    }

    #[test]
    fn validates_arithmetic_coherence_and_ranges() {
        let mutate = |f: fn(&mut serde_json::Value)| {
            let mut val: serde_json::Value =
                serde_json::from_str(SPEC_EXAMPLE_JSON).expect("parse base");
            f(&mut val);
            serde_json::to_string(&val).expect("serialize")
        };

        // tg delta off by > 0.5 pp
        assert!(
            BenchReportV1::parse_json(&mutate(|v| {
                v["results"]["tgDeltaVsDefaultsPercent"] = serde_json::json!(21.5);
            }))
            .is_err()
        );

        // pp delta off by > 0.5 pp
        assert!(
            BenchReportV1::parse_json(&mutate(|v| {
                v["results"]["ppDeltaVsDefaultsPercent"] = serde_json::json!(5.0);
            }))
            .is_err()
        );

        // missing delta with defaults present
        assert!(
            BenchReportV1::parse_json(&mutate(|v| {
                v["results"]
                    .as_object_mut()
                    .expect("obj")
                    .remove("tgDeltaVsDefaultsPercent");
            }))
            .is_err()
        );

        // delta present without defaults
        assert!(
            BenchReportV1::parse_json(&mutate(|v| {
                let obj = v["results"].as_object_mut().expect("obj");
                obj.remove("defaultsPpTps");
                obj.remove("defaultsTgTps");
            }))
            .is_err()
        );

        // out of range speeds
        assert!(
            BenchReportV1::parse_json(&mutate(|v| {
                v["results"]["chosenTgTps"] = serde_json::json!(5001.0);
            }))
            .is_err()
        );
        assert!(
            BenchReportV1::parse_json(&mutate(|v| {
                v["results"]["chosenPpTps"] = serde_json::json!(50001.0);
            }))
            .is_err()
        );
        assert!(
            BenchReportV1::parse_json(&mutate(|v| {
                v["results"]["heuristicTgTps"] = serde_json::json!(0.0);
            }))
            .is_err()
        );

        // both *_were_already_best true
        assert!(
            BenchReportV1::parse_json(&mutate(|v| {
                v["results"]["defaultsWereAlreadyBest"] = serde_json::json!(true);
                v["results"]["heuristicWasAlreadyBest"] = serde_json::json!(true);
            }))
            .is_err()
        );
    }

    #[test]
    fn utc_date_formatting_and_validation() {
        assert_eq!(format_utc_date_from_unix_secs(0), "1970-01-01");
        assert_eq!(format_utc_date_from_unix_secs(1_709_164_800), "2024-02-29");
        assert_eq!(format_utc_date_from_unix_secs(1_798_848_000), "2027-01-02");

        for bad_date in [
            "2025-02-29",
            "2027-01-02T01:36:57Z",
            "2027-13-01",
            "2019-12-31",
        ] {
            let mutated = SPEC_EXAMPLE_JSON.replace("2027-01-02", bad_date);
            assert!(
                BenchReportV1::parse_json(&mutated).is_err(),
                "expected invalid date rejection for {bad_date}"
            );
        }
    }

    #[test]
    fn shareable_config_validation_and_local_resolution() {
        let invalid_ub = ShareableBenchConfig {
            batch_size: Some(256),
            ubatch_size: Some(512),
            ..ShareableBenchConfig::default()
        };
        assert!(invalid_ub.validate().is_err());

        let invalid_threads = ShareableBenchConfig {
            threads: Some(999),
            ..ShareableBenchConfig::default()
        };
        assert!(invalid_threads.validate().is_err());

        // Seed from a big RTX 4090 machine resolved on a smaller 6 GB GPU + dense model.
        let seed = ShareableBenchConfig {
            threads: Some(32),
            gpu_layers: Some(40),
            ctx_size: Some(32768),
            batch_size: Some(2048),
            ubatch_size: Some(1024),
            flash_attn: Some(FlashAttnMode::Off),
            cache_type_k: Some(KvCacheType::F16),
            cache_type_v: Some(KvCacheType::F16),
            no_mmap: false,
            mlock: true,
            no_op_offload: true,
            cpu_moe: true,
            n_cpu_moe: Some(12),
        };
        let small_gpu_hw = sample_dgpu_hw(16, 8, 6);
        let dense_model = sample_model(Some("dense-8b"), "dense-8b.gguf", 5 * GIB, 32, false);
        let mut flags = SupportedFlags::default();
        flags.flags.insert("-t".to_owned());
        flags.flags.insert("-ngl".to_owned());
        flags.flags.insert("-c".to_owned());
        flags.flags.insert("-b".to_owned());
        flags.flags.insert("-ub".to_owned());
        flags.flags.insert("-fa".to_owned());
        flags.flash_attn_style = FlashAttnFlagStyle::BooleanFlag;

        let res = seed
            .resolve_for_local_model(
                &small_gpu_hw,
                &dense_model,
                Some(&flags),
                &["cuda".to_owned()],
                "127.0.0.1",
                8080,
            )
            .expect("resolve safely");
        assert_eq!(res.config.threads, Some(12));
        assert!(res.config.gpu_layers.unwrap_or(99) < 32);
        assert_eq!(res.config.flash_attn, None);
        assert!(!res.config.no_op_offload);
        assert!(!res.config.cpu_moe);
        assert_eq!(res.config.n_cpu_moe, None);
        assert!(!res.config.mlock);
        assert!(res.config.batch_size <= res.config.ctx_size);
        assert!(!res.adjustments.is_empty());

        // CPU-only host clamps gpu_layers to 0.
        let mut cpu_only_hw = sample_igpu_hw();
        cpu_only_hw.gpus.clear();
        let cpu_res = seed
            .resolve_for_local_model(
                &cpu_only_hw,
                &dense_model,
                None,
                &["cpu".to_owned()],
                "127.0.0.1",
                8080,
            )
            .expect("resolve cpu-only");
        assert_eq!(cpu_res.config.gpu_layers, Some(0));
    }
}
