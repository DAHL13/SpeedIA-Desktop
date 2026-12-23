//! Pure engine configuration, flag compatibility parsing, and command builder.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::catalog::{ParamCatalog, ParamDefinition};
use crate::planner::KvCacheType;
use crate::{CoreError, validate_schema};

/// Versioned schema identifier for [`EngineConfig`].
pub const ENGINE_CONFIG_SCHEMA_V1: &str = "speedia.engine_config.v1";

/// Flash Attention setting supported by `llama.cpp`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlashAttnMode {
    Auto,
    On,
    Off,
}

impl FlashAttnMode {
    /// CLI value used by modern `llama.cpp` builds (`-fa on|off|auto`).
    pub fn llama_flag_value(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::On => "on",
            Self::Off => "off",
        }
    }
}

/// How `-fa` / `--flash-attn` behaves in a specific `llama.cpp` build.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlashAttnFlagStyle {
    /// Older builds where `-fa` takes no argument (boolean toggle).
    BooleanFlag,
    /// Modern builds where `-fa [on|off|auto]` accepts a value argument.
    ValueFlag,
    #[default]
    Unknown,
}

/// CLI flags and syntax detected from `llama-server --help`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupportedFlags {
    pub flags: BTreeSet<String>,
    pub flash_attn_style: FlashAttnFlagStyle,
}

impl SupportedFlags {
    /// Returns `true` if `flag` was advertised by the binary's `--help`.
    pub fn supports(&self, flag: &str) -> bool {
        self.flags.contains(flag)
    }
}

/// Full engine launch configuration consumed by [`build_command`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EngineConfig {
    pub schema: String,
    pub model_path: String,
    pub host: String,
    pub port: u16,
    pub threads: Option<u32>,
    pub gpu_layers: Option<u32>,
    pub ctx_size: Option<u32>,
    pub batch_size: Option<u32>,
    pub ubatch_size: Option<u32>,
    pub flash_attn: Option<FlashAttnMode>,
    pub cache_type_k: Option<KvCacheType>,
    pub cache_type_v: Option<KvCacheType>,
    pub no_mmap: bool,
    pub mlock: bool,
    #[serde(default)]
    pub no_op_offload: bool,
    pub cpu_moe: bool,
    pub n_cpu_moe: Option<u32>,
    pub override_tensors: Vec<String>,
    #[serde(default)]
    pub metrics: bool,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            schema: ENGINE_CONFIG_SCHEMA_V1.to_owned(),
            model_path: String::new(),
            host: "127.0.0.1".to_owned(),
            port: 8080,
            threads: None,
            gpu_layers: None,
            ctx_size: None,
            batch_size: None,
            ubatch_size: None,
            flash_attn: None,
            cache_type_k: None,
            cache_type_v: None,
            no_mmap: false,
            mlock: false,
            no_op_offload: false,
            cpu_moe: false,
            n_cpu_moe: None,
            override_tensors: Vec::new(),
            metrics: false,
        }
    }
}

/// Maximum number of `-ot` / `--override-tensor` rules accepted in one config.
pub const MAX_OVERRIDE_TENSORS: usize = 32;

/// Maximum byte length of a single `-ot` / `--override-tensor` rule.
pub const MAX_OVERRIDE_TENSOR_LEN: usize = 256;

impl EngineConfig {
    /// Creates a minimal configuration targeting `127.0.0.1:8080` for `model_path`.
    pub fn new(model_path: impl Into<String>) -> Self {
        Self {
            model_path: model_path.into(),
            ..Self::default()
        }
    }

    /// Validates schema version, `127.0.0.1`-only host restriction, catalog numeric bounds,
    /// and `override_tensors` syntax without requiring `model_path` (used for profile templates).
    pub fn validate_parameters(&self) -> Result<(), CoreError> {
        validate_schema(&self.schema, ENGINE_CONFIG_SCHEMA_V1)?;

        if self.host != "127.0.0.1" {
            return Err(CoreError::Validation(format!(
                "engine host must be 127.0.0.1, got '{}'",
                self.host
            )));
        }

        if self.model_path.chars().any(char::is_control) {
            return Err(CoreError::Validation(
                "model_path must not contain control characters".to_owned(),
            ));
        }

        let catalog = ParamCatalog::default_catalog();
        validate_catalog_int(catalog, "port", i64::from(self.port))?;
        if let Some(threads) = self.threads {
            validate_catalog_int(catalog, "threads", i64::from(threads))?;
        }
        if let Some(gpu_layers) = self.gpu_layers {
            validate_catalog_int(catalog, "gpu_layers", i64::from(gpu_layers))?;
        }
        if let Some(ctx_size) = self.ctx_size {
            validate_catalog_int(catalog, "ctx_size", i64::from(ctx_size))?;
        }
        if let Some(batch_size) = self.batch_size {
            validate_catalog_int(catalog, "batch_size", i64::from(batch_size))?;
        }
        if let Some(ubatch_size) = self.ubatch_size {
            validate_catalog_int(catalog, "ubatch_size", i64::from(ubatch_size))?;
        }
        if let Some(n_cpu_moe) = self.n_cpu_moe {
            validate_catalog_int(catalog, "n_cpu_moe", i64::from(n_cpu_moe))?;
        }

        validate_override_tensors(&self.override_tensors)?;

        Ok(())
    }

    /// Validates schema version, loopback host restriction, port, numeric bounds, and `model_path`.
    pub fn validate(&self) -> Result<(), CoreError> {
        self.validate_parameters()?;
        if self.model_path.trim().is_empty() {
            return Err(CoreError::Validation(
                "model_path must not be empty".to_owned(),
            ));
        }
        if self
            .model_path
            .chars()
            .any(|c| c.is_control() || is_bidi_control(c))
        {
            return Err(CoreError::Validation(
                "model_path must not contain control or bidirectional override characters"
                    .to_owned(),
            ));
        }
        Ok(())
    }
}

/// Machine-readable reason code for [`OmittedFlagWarning`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OmittedFlagReasonCode {
    #[default]
    UnsupportedByBuild,
    BooleanFlashAttnOnly,
    NotSupportedByOllama,
}

/// Warning emitted when a configured parameter has no matching flag in the target binary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OmittedFlagWarning {
    pub param: String,
    pub flag: String,
    pub reason: String,
    #[serde(default)]
    pub reason_code: OmittedFlagReasonCode,
}

/// Result of [`build_command`], containing the exact argv vector and any omitted flags.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandBuildResult {
    pub args: Vec<String>,
    pub omitted_flags: Vec<OmittedFlagWarning>,
}

impl CommandBuildResult {
    /// Formats the built argument vector as a readable, copyable command line.
    pub fn command_line(&self) -> String {
        format_command_line(&self.args)
    }
}

/// Extracts supported CLI flags and `-fa` syntax style from `llama-server --help` output.
pub fn parse_llama_help(help_text: &str) -> SupportedFlags {
    let mut flags = BTreeSet::new();
    let mut flash_attn_style = FlashAttnFlagStyle::Unknown;

    for raw_line in help_text.lines() {
        let trimmed = raw_line.trim_start();
        // Option lines in llama.cpp `--help` begin with `-` (e.g., `-t, --threads N` or `--no-mmap`).
        let is_option_line = trimmed.starts_with('-');
        let mut line_has_flash_attn = false;

        for token in raw_line.split_whitespace() {
            let cleaned = clean_flag_token(token);
            if is_valid_flag_token(cleaned) {
                if is_option_line {
                    flags.insert(cleaned.to_owned());
                    if matches!(cleaned, "-fa" | "--flash-attn") {
                        line_has_flash_attn = true;
                    }
                } else if !flags.contains(cleaned) && cleaned.starts_with("--") {
                    // Also record long flags referenced inline when they weren't on a dedicated line.
                    flags.insert(cleaned.to_owned());
                }
            }
        }

        if line_has_flash_attn {
            let lower = raw_line.to_ascii_lowercase();
            if lower.contains("on|off")
                || lower.contains("[on|off")
                || lower.contains("<on|off")
                || lower.contains("'on'")
                || lower.contains("mode")
            {
                flash_attn_style = FlashAttnFlagStyle::ValueFlag;
            } else if flash_attn_style == FlashAttnFlagStyle::Unknown {
                flash_attn_style = FlashAttnFlagStyle::BooleanFlag;
            }
        }
    }

    SupportedFlags {
        flags,
        flash_attn_style,
    }
}

/// Parses a `llama.cpp` version string from `--version` output.
pub fn parse_llama_version(output: &str) -> Option<String> {
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if let Some(idx) = lower.find("version:") {
            let value = trimmed[idx + "version:".len()..].trim();
            if !value.is_empty() {
                return Some(value.to_owned());
            }
        }
        if let Some(rest) = trimmed.strip_prefix('b')
            && !rest.is_empty()
            && rest
                .chars()
                .take_while(|c| !c.is_whitespace())
                .all(|c| c.is_ascii_digit())
        {
            return Some(trimmed.to_owned());
        }
    }
    None
}

/// Builds the full command-line argument vector (starting with `binary`) without side effects.
///
/// When `supported` is provided, each configured option is checked against the binary's
/// advertised flags; unsupported flags are omitted and recorded in `omitted_flags`.
pub fn build_command(
    binary: &str,
    config: &EngineConfig,
    supported: Option<&SupportedFlags>,
) -> Result<CommandBuildResult, CoreError> {
    let binary = binary.trim();
    if binary.is_empty() {
        return Err(CoreError::Validation(
            "engine binary path must not be empty".to_owned(),
        ));
    }
    config.validate()?;

    let catalog = ParamCatalog::default_catalog();
    let mut args = vec![binary.to_owned()];
    let mut omitted_flags = Vec::new();

    push_value_opt(
        &mut args,
        &mut omitted_flags,
        catalog,
        "model_path",
        config.model_path.trim(),
        supported,
    );
    push_value_opt(
        &mut args,
        &mut omitted_flags,
        catalog,
        "host",
        config.host.trim(),
        supported,
    );
    push_value_opt(
        &mut args,
        &mut omitted_flags,
        catalog,
        "port",
        &config.port.to_string(),
        supported,
    );

    if let Some(threads) = config.threads {
        push_value_opt(
            &mut args,
            &mut omitted_flags,
            catalog,
            "threads",
            &threads.to_string(),
            supported,
        );
    }
    if let Some(ngl) = config.gpu_layers {
        push_value_opt(
            &mut args,
            &mut omitted_flags,
            catalog,
            "gpu_layers",
            &ngl.to_string(),
            supported,
        );
    }
    if let Some(ctx) = config.ctx_size {
        push_value_opt(
            &mut args,
            &mut omitted_flags,
            catalog,
            "ctx_size",
            &ctx.to_string(),
            supported,
        );
    }
    if let Some(batch) = config.batch_size {
        push_value_opt(
            &mut args,
            &mut omitted_flags,
            catalog,
            "batch_size",
            &batch.to_string(),
            supported,
        );
    }
    if let Some(ubatch) = config.ubatch_size {
        push_value_opt(
            &mut args,
            &mut omitted_flags,
            catalog,
            "ubatch_size",
            &ubatch.to_string(),
            supported,
        );
    }

    if let Some(flash_attn) = config.flash_attn {
        let spec = catalog_spec(catalog, "flash_attn");
        match resolve_flag(spec, supported) {
            Some(flag) => {
                let style = supported
                    .map(|s| s.flash_attn_style)
                    .unwrap_or(FlashAttnFlagStyle::ValueFlag);
                match style {
                    FlashAttnFlagStyle::BooleanFlag => match flash_attn {
                        FlashAttnMode::On => args.push(flag.to_owned()),
                        FlashAttnMode::Off => {}
                        FlashAttnMode::Auto => omitted_flags.push(OmittedFlagWarning {
                            param: spec.id.clone(),
                            flag: flag.to_owned(),
                            reason: "this build only supports boolean -fa without 'auto'"
                                .to_owned(),
                            reason_code: OmittedFlagReasonCode::BooleanFlashAttnOnly,
                        }),
                    },
                    FlashAttnFlagStyle::ValueFlag | FlashAttnFlagStyle::Unknown => {
                        args.push(flag.to_owned());
                        args.push(flash_attn.llama_flag_value().to_owned());
                    }
                }
            }
            None => omitted_flags.push(OmittedFlagWarning {
                param: spec.id.clone(),
                flag: spec.flag.clone(),
                reason: "flag is not supported by the installed llama.cpp build".to_owned(),
                reason_code: OmittedFlagReasonCode::UnsupportedByBuild,
            }),
        }
    }

    if let Some(ctk) = config.cache_type_k {
        push_value_opt(
            &mut args,
            &mut omitted_flags,
            catalog,
            "cache_type_k",
            ctk.llama_flag_value(),
            supported,
        );
    }
    if let Some(ctv) = config.cache_type_v {
        push_value_opt(
            &mut args,
            &mut omitted_flags,
            catalog,
            "cache_type_v",
            ctv.llama_flag_value(),
            supported,
        );
    }

    if config.no_mmap || config.mlock {
        let no_mmap_spec = catalog_spec(catalog, "no_mmap");
        let mlock_spec = catalog_spec(catalog, "mlock");
        let load_mode_spec = catalog_spec(catalog, "load_mode");
        let supports_legacy = supported.is_none_or(|sf| {
            (!config.no_mmap || resolve_flag(no_mmap_spec, Some(sf)).is_some())
                && (!config.mlock || resolve_flag(mlock_spec, Some(sf)).is_some())
        });
        if supports_legacy {
            if config.no_mmap {
                push_bool_opt(&mut args, &mut omitted_flags, catalog, "no_mmap", supported);
            }
            if config.mlock {
                push_bool_opt(&mut args, &mut omitted_flags, catalog, "mlock", supported);
            }
        } else if let Some(load_flag) = resolve_flag(load_mode_spec, supported) {
            let mode = match (config.no_mmap, config.mlock) {
                (true, true) => "mlock",
                (true, false) => "none",
                (false, true) => "mmap+mlock",
                (false, false) => "auto",
            };
            args.push(load_flag.to_owned());
            args.push(mode.to_owned());
        } else {
            if config.no_mmap {
                push_bool_opt(&mut args, &mut omitted_flags, catalog, "no_mmap", supported);
            }
            if config.mlock {
                push_bool_opt(&mut args, &mut omitted_flags, catalog, "mlock", supported);
            }
        }
    }
    if config.no_op_offload {
        push_bool_opt(
            &mut args,
            &mut omitted_flags,
            catalog,
            "no_op_offload",
            supported,
        );
    }
    if config.cpu_moe {
        push_bool_opt(&mut args, &mut omitted_flags, catalog, "cpu_moe", supported);
    }
    if let Some(n_cpu_moe) = config.n_cpu_moe {
        push_value_opt(
            &mut args,
            &mut omitted_flags,
            catalog,
            "n_cpu_moe",
            &n_cpu_moe.to_string(),
            supported,
        );
    }

    for rule in &config.override_tensors {
        let trimmed = rule.trim();
        if !trimmed.is_empty() {
            push_value_opt(
                &mut args,
                &mut omitted_flags,
                catalog,
                "override_tensors",
                trimmed,
                supported,
            );
        }
    }

    if config.metrics {
        push_bool_opt(&mut args, &mut omitted_flags, catalog, "metrics", supported);
    }

    Ok(CommandBuildResult {
        args,
        omitted_flags,
    })
}

fn is_bidi_control(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

fn strip_unsafe_display_chars(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.peek().copied() {
                // CSI sequence: ESC [ <params> <final byte 0x40..=0x7E>
                Some('[') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if ('@'..='~').contains(&next) {
                            break;
                        }
                    }
                }
                // OSC sequence: ESC ] ... (BEL or ST)
                Some(']') => {
                    chars.next();
                    while let Some(next) = chars.next() {
                        if next == '\x07' {
                            break;
                        }
                        if next == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                // 2-byte ESC sequence
                Some(next) if ('@'..='_').contains(&next) => {
                    chars.next();
                }
                _ => {}
            }
            continue;
        }
        if c.is_control() || is_bidi_control(c) {
            continue;
        }
        out.push(c);
    }
    out
}

fn is_safe_unquoted_shell_token(arg: &str) -> bool {
    !arg.is_empty()
        && arg.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(b, b'.' | b'_' | b':' | b'/' | b'\\' | b'=' | b'-')
        })
}

/// Formats an argument vector as a readable shell command string for display and copying.
///
/// Strips ANSI escape sequences, control characters, and Unicode BiDi overrides, and wraps
/// any argument outside `[A-Za-z0-9._:/\\=-]` in literal single quotes so PowerShell/POSIX
/// shells do not expand metacharacters when the user copies and pastes the preview.
pub fn format_command_line(args: &[String]) -> String {
    args.iter()
        .map(|raw| {
            let sanitized = strip_unsafe_display_chars(raw);
            if is_safe_unquoted_shell_token(&sanitized) {
                sanitized
            } else if cfg!(windows) {
                format!("'{}'", sanitized.replace('\'', "''"))
            } else {
                format!("'{}'", sanitized.replace('\'', "'\\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn validate_catalog_int(
    catalog: &ParamCatalog,
    param_id: &str,
    value: i64,
) -> Result<(), CoreError> {
    let spec = catalog_spec(catalog, param_id);
    if let Some(range) = &spec.range
        && (value < range.min || value > range.max)
    {
        return Err(CoreError::Validation(format!(
            "{param_id} must be within {}..={}, got {value}",
            range.min, range.max
        )));
    }
    Ok(())
}

fn validate_override_tensors(rules: &[String]) -> Result<(), CoreError> {
    if rules.len() > MAX_OVERRIDE_TENSORS {
        return Err(CoreError::Validation(format!(
            "override_tensors supports at most {MAX_OVERRIDE_TENSORS} rules, got {}",
            rules.len()
        )));
    }

    for rule in rules {
        if rule.is_empty() || rule.len() > MAX_OVERRIDE_TENSOR_LEN {
            return Err(CoreError::Validation(format!(
                "override_tensors rule must be 1..={MAX_OVERRIDE_TENSOR_LEN} bytes"
            )));
        }
        if rule.starts_with('-') {
            return Err(CoreError::Validation(
                "override_tensors rule must not start with '-'".to_owned(),
            ));
        }
        if rule.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err(CoreError::Validation(
                "override_tensors rule must not contain whitespace or control characters"
                    .to_owned(),
            ));
        }
        if rule.contains("$(") {
            return Err(CoreError::Validation(
                "override_tensors rule must not contain command substitution syntax".to_owned(),
            ));
        }

        let Some((pattern, target)) = rule.rsplit_once('=') else {
            return Err(CoreError::Validation(
                "override_tensors rule must use '<pattern>=<buffer_type>' format".to_owned(),
            ));
        };
        if pattern.is_empty() || target.is_empty() {
            return Err(CoreError::Validation(
                "override_tensors rule requires non-empty pattern and buffer target".to_owned(),
            ));
        }

        let pattern_ok = pattern.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(
                    c,
                    '.' | '_'
                        | '-'
                        | '*'
                        | '+'
                        | '?'
                        | '^'
                        | '$'
                        | '['
                        | ']'
                        | '('
                        | ')'
                        | '|'
                        | '\\'
                        | '{'
                        | '}'
                        | ','
                )
        });
        if !pattern_ok {
            return Err(CoreError::Validation(format!(
                "override_tensors pattern '{pattern}' contains unsupported characters"
            )));
        }

        let mut target_chars = target.chars();
        let target_ok = target.len() <= 32
            && target_chars.next().is_some_and(|c| c.is_ascii_alphabetic())
            && target_chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | ':' | '-'));
        if !target_ok {
            return Err(CoreError::Validation(format!(
                "override_tensors target '{target}' must be a valid buffer device identifier"
            )));
        }
    }

    Ok(())
}

fn catalog_spec<'a>(catalog: &'a ParamCatalog, param_id: &str) -> &'a ParamDefinition {
    catalog
        .get(param_id)
        .expect("parameter id must exist in embedded param_catalog.json")
}

fn resolve_flag<'a>(
    spec: &'a ParamDefinition,
    supported: Option<&SupportedFlags>,
) -> Option<&'a str> {
    match supported {
        None => Some(spec.flag.as_str()),
        Some(sf) => spec
            .aliases
            .iter()
            .map(String::as_str)
            .find(|alias| sf.supports(alias)),
    }
}

fn push_value_opt(
    args: &mut Vec<String>,
    omitted: &mut Vec<OmittedFlagWarning>,
    catalog: &ParamCatalog,
    param_id: &str,
    value: &str,
    supported: Option<&SupportedFlags>,
) {
    let spec = catalog_spec(catalog, param_id);
    match resolve_flag(spec, supported) {
        Some(flag) => {
            args.push(flag.to_owned());
            args.push(value.to_owned());
        }
        None => omitted.push(OmittedFlagWarning {
            param: spec.id.clone(),
            flag: spec.flag.clone(),
            reason: "flag is not supported by the installed llama.cpp build".to_owned(),
            reason_code: OmittedFlagReasonCode::UnsupportedByBuild,
        }),
    }
}

fn push_bool_opt(
    args: &mut Vec<String>,
    omitted: &mut Vec<OmittedFlagWarning>,
    catalog: &ParamCatalog,
    param_id: &str,
    supported: Option<&SupportedFlags>,
) {
    let spec = catalog_spec(catalog, param_id);
    match resolve_flag(spec, supported) {
        Some(flag) => args.push(flag.to_owned()),
        None => omitted.push(OmittedFlagWarning {
            param: spec.id.clone(),
            flag: spec.flag.clone(),
            reason: "flag is not supported by the installed llama.cpp build".to_owned(),
            reason_code: OmittedFlagReasonCode::UnsupportedByBuild,
        }),
    }
}

fn clean_flag_token(token: &str) -> &str {
    token.trim_matches(|c: char| matches!(c, ',' | ';' | ')' | '(' | '[' | ']' | ':'))
}

fn is_valid_flag_token(token: &str) -> bool {
    if let Some(rest) = token.strip_prefix("--") {
        let mut chars = rest.chars();
        let Some(first) = chars.next() else {
            return false;
        };
        first.is_ascii_alphabetic()
            && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    } else if let Some(rest) = token.strip_prefix('-') {
        let mut chars = rest.chars();
        let Some(first) = chars.next() else {
            return false;
        };
        first.is_ascii_alphabetic() && chars.all(|c| c.is_ascii_alphanumeric() || c == '-')
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_HELP_MODERN: &str = "\
usage: llama-server [options]

----- common params -----
  -h,    --help                         print usage and exit
         --version                      show version and build info
  -t,    --threads N                    number of CPU threads to use during generation (default: -1)
  -c,    --ctx-size N                   size of the prompt context (default: 4096)
  -b,    --batch-size N                 logical maximum batch size (default: 2048)
  -ub,   --ubatch-size N                physical maximum batch size (default: 512)
  -fa,   --flash-attn [on|off|auto]     set Flash Attention use ('on', 'off', or 'auto')
         --no-mmap                      do not memory-map model
         --mlock                        force system to keep model in RAM
  -ngl,  --n-gpu-layers N               max. number of layers to store in VRAM
  -ctk,  --cache-type-k TYPE            KV cache data type for K
  -ctv,  --cache-type-v TYPE            KV cache data type for V
  -ot,   --override-tensor EXPR         override tensor buffer type
         --cpu-moe                      keep all Mixture of Experts weights in the CPU
         --n-cpu-moe N                  keep Mixture of Experts weights of first N layers in CPU
  -m,    --model FNAME                  model path
         --host HOST                    ip address to listen (default: 127.0.0.1)
         --port PORT                    port to listen (default: 8080)
";

    #[test]
    fn parse_llama_help_extracts_flags_and_value_flash_attn() {
        let parsed = parse_llama_help(SAMPLE_HELP_MODERN);
        assert!(parsed.supports("-m"));
        assert!(parsed.supports("--model"));
        assert!(parsed.supports("--host"));
        assert!(parsed.supports("--port"));
        assert!(parsed.supports("-ngl"));
        assert!(parsed.supports("-fa"));
        assert!(parsed.supports("--cache-type-k"));
        assert!(parsed.supports("--cpu-moe"));
        assert!(!parsed.supports("-1"));
        assert_eq!(parsed.flash_attn_style, FlashAttnFlagStyle::ValueFlag);
    }

    #[test]
    fn parse_llama_help_detects_boolean_flash_attn() {
        let old_help = "\
  -m, --model FNAME     model path
  -fa, --flash-attn     enable Flash Attention
";
        let parsed = parse_llama_help(old_help);
        assert_eq!(parsed.flash_attn_style, FlashAttnFlagStyle::BooleanFlag);
    }

    #[test]
    fn parse_llama_version_extracts_build_info() {
        let out = "version: 5234 (1a2b3c4d)\nbuilt with MSVC 19.44 for x64";
        assert_eq!(parse_llama_version(out), Some("5234 (1a2b3c4d)".to_owned()));
        assert_eq!(parse_llama_version("b13090\n"), Some("b13090".to_owned()));
        assert_eq!(parse_llama_version("no version here"), None);
    }

    #[test]
    fn build_command_minimal_and_full_configs() {
        let minimal = EngineConfig::new("C:\\models\\tiny.gguf");
        let built = build_command("llama-server.exe", &minimal, None).expect("build minimal");
        assert_eq!(
            built.args,
            vec![
                "llama-server.exe",
                "-m",
                "C:\\models\\tiny.gguf",
                "--host",
                "127.0.0.1",
                "--port",
                "8080",
            ]
        );
        assert!(built.omitted_flags.is_empty());

        let mut full = EngineConfig::new("models/demo.gguf");
        full.threads = Some(6);
        full.gpu_layers = Some(32);
        full.ctx_size = Some(8192);
        full.batch_size = Some(1024);
        full.ubatch_size = Some(256);
        full.flash_attn = Some(FlashAttnMode::On);
        full.cache_type_k = Some(KvCacheType::Q8_0);
        full.cache_type_v = Some(KvCacheType::Q4_0);
        full.no_mmap = true;
        full.mlock = true;
        full.cpu_moe = true;
        full.n_cpu_moe = Some(4);
        full.override_tensors = vec![".ffn_.*_exps.=CPU".to_owned()];

        let supported = parse_llama_help(SAMPLE_HELP_MODERN);
        let built_full =
            build_command("llama-server", &full, Some(&supported)).expect("build full");
        assert!(built_full.omitted_flags.is_empty());
        assert_eq!(
            built_full.args,
            vec![
                "llama-server",
                "-m",
                "models/demo.gguf",
                "--host",
                "127.0.0.1",
                "--port",
                "8080",
                "-t",
                "6",
                "-ngl",
                "32",
                "-c",
                "8192",
                "-b",
                "1024",
                "-ub",
                "256",
                "-fa",
                "on",
                "--cache-type-k",
                "q8_0",
                "--cache-type-v",
                "q4_0",
                "--no-mmap",
                "--mlock",
                "--cpu-moe",
                "--n-cpu-moe",
                "4",
                "-ot",
                ".ffn_.*_exps.=CPU",
            ]
        );
    }

    #[test]
    fn build_command_adapts_and_warns_when_flags_missing() {
        let legacy_help = "\
  --model FNAME      model path
  --host HOST        host
  --port PORT        port
  -fa                enable flash attn
";
        let supported = parse_llama_help(legacy_help);
        let mut cfg = EngineConfig::new("model.gguf");
        cfg.flash_attn = Some(FlashAttnMode::On);
        cfg.cpu_moe = true;
        cfg.cache_type_k = Some(KvCacheType::Q8_0);

        let result = build_command("llama-server", &cfg, Some(&supported)).expect("build");
        assert_eq!(
            result.args,
            vec![
                "llama-server",
                "--model",
                "model.gguf",
                "--host",
                "127.0.0.1",
                "--port",
                "8080",
                "-fa",
            ]
        );
        assert_eq!(result.omitted_flags.len(), 2);
        assert_eq!(result.omitted_flags[0].param, "cache_type_k");
        assert_eq!(result.omitted_flags[1].param, "cpu_moe");
    }

    #[test]
    fn build_command_validates_loopback_port_and_zero_bounds() {
        let mut bad_host = EngineConfig::new("m.gguf");
        bad_host.host = "0.0.0.0".to_owned();
        assert!(build_command("llama-server", &bad_host, None).is_err());

        let mut bad_port = EngineConfig::new("m.gguf");
        bad_port.port = 0;
        assert!(build_command("llama-server", &bad_port, None).is_err());

        let mut zero_threads = EngineConfig::new("m.gguf");
        zero_threads.threads = Some(0);
        assert!(build_command("llama-server", &zero_threads, None).is_err());

        let mut zero_ngl = EngineConfig::new("m.gguf");
        zero_ngl.gpu_layers = Some(0);
        assert!(build_command("llama-server", &zero_ngl, None).is_ok());
    }

    #[test]
    fn build_command_adapts_no_mmap_and_mlock_to_modern_load_mode() {
        let modern_load_help = "\
  -m,    --model FNAME        model path
         --host HOST          host
         --port PORT          port
  -lm,   --load-mode MODE     model loading mode
";
        let supported = parse_llama_help(modern_load_help);

        let mut cfg = EngineConfig::new("model.gguf");
        cfg.no_mmap = true;
        cfg.mlock = false;
        let res = build_command("llama-server", &cfg, Some(&supported)).expect("build none");
        assert!(res.omitted_flags.is_empty());
        assert!(res.args.windows(2).any(|w| w == ["-lm", "none"]));

        cfg.no_mmap = false;
        cfg.mlock = true;
        let res = build_command("llama-server", &cfg, Some(&supported)).expect("build mmap+mlock");
        assert!(res.args.windows(2).any(|w| w == ["-lm", "mmap+mlock"]));

        cfg.no_mmap = true;
        cfg.mlock = true;
        let res = build_command("llama-server", &cfg, Some(&supported)).expect("build mlock");
        assert!(res.args.windows(2).any(|w| w == ["-lm", "mlock"]));
    }

    #[test]
    fn format_command_line_quotes_paths_with_spaces() {
        let args = vec![
            "C:\\Program Files\\llama\\llama-server.exe".to_owned(),
            "-m".to_owned(),
            "C:\\My Models\\model.gguf".to_owned(),
            "--port".to_owned(),
            "8080".to_owned(),
        ];
        assert_eq!(
            format_command_line(&args),
            "'C:\\Program Files\\llama\\llama-server.exe' -m 'C:\\My Models\\model.gguf' --port 8080"
        );
    }

    #[test]
    fn format_command_line_safely_quotes_shell_metacharacters_and_strips_bidi_control() {
        let args = vec![
            "llama-server".to_owned(),
            "-m".to_owned(),
            "$(calc.exe)".to_owned(),
            "-ot".to_owned(),
            "foo&calc.exe".to_owned(),
            "%COMSPEC%".to_owned(),
            "`whoami`".to_owned(),
            "it's".to_owned(),
            "safe\n--host\u{202E}0.0.0.0".to_owned(),
            "\x1b[31mred\x1b[0m".to_owned(),
        ];
        let formatted = format_command_line(&args);
        assert!(formatted.contains("'$(calc.exe)'"), "got: {formatted}");
        assert!(formatted.contains("'foo&calc.exe'"), "got: {formatted}");
        assert!(formatted.contains("'%COMSPEC%'"), "got: {formatted}");
        assert!(formatted.contains("'`whoami`'"), "got: {formatted}");
        if cfg!(windows) {
            assert!(formatted.contains("'it''s'"), "got: {formatted}");
        } else {
            assert!(formatted.contains("'it'\\''s'"), "got: {formatted}");
        }
        assert!(
            !formatted.contains('\n'),
            "newlines must be stripped: {formatted}"
        );
        assert!(
            !formatted.contains('\u{202E}'),
            "BiDi overrides must be stripped: {formatted}"
        );
        assert!(
            !formatted.contains('\x1b'),
            "ANSI escape bytes must be stripped: {formatted}"
        );
    }

    #[test]
    fn engine_config_json_round_trip() {
        let mut cfg = EngineConfig::new("demo.gguf");
        cfg.flash_attn = Some(FlashAttnMode::Auto);
        cfg.cache_type_k = Some(KvCacheType::Q8_0);
        let json = serde_json::to_string(&cfg).expect("serialize");
        let decoded: EngineConfig = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(decoded, cfg);
    }

    #[test]
    fn validate_parameters_enforces_only_127_0_0_1_catalog_ranges_and_override_tensors() {
        for forbidden_host in ["localhost", "::1", "0.0.0.0", "127.0.0.2", " 127.0.0.1 "] {
            let mut cfg = EngineConfig::new("m.gguf");
            cfg.host = forbidden_host.to_owned();
            assert!(
                cfg.validate_parameters().is_err(),
                "host '{forbidden_host}' must be rejected"
            );
        }

        let mut cfg = EngineConfig::new("m.gguf");
        cfg.threads = Some(257);
        assert!(cfg.validate_parameters().is_err());

        let mut cfg = EngineConfig::new("m.gguf");
        cfg.gpu_layers = Some(1000);
        assert!(cfg.validate_parameters().is_err());

        let mut cfg = EngineConfig::new("m.gguf");
        cfg.ctx_size = Some(64);
        assert!(cfg.validate_parameters().is_err());
        cfg.ctx_size = Some(1_048_577);
        assert!(cfg.validate_parameters().is_err());

        let mut cfg = EngineConfig::new("m.gguf");
        cfg.batch_size = Some(16_385);
        assert!(cfg.validate_parameters().is_err());

        let mut cfg = EngineConfig::new("m.gguf");
        cfg.ubatch_size = Some(8_193);
        assert!(cfg.validate_parameters().is_err());

        let mut cfg = EngineConfig::new("m.gguf");
        cfg.n_cpu_moe = Some(257);
        assert!(cfg.validate_parameters().is_err());

        for bad_ot in [
            "$(calc.exe)",
            "$(calc.exe)=CPU",
            "foo&calc.exe=CPU",
            "--host=0.0.0.0",
            "blk\\.0=CPU\n--host 0.0.0.0",
            "=CPU",
            ".ffn_.*=",
            "foo=CPU;bar",
        ] {
            let mut cfg = EngineConfig::new("m.gguf");
            cfg.override_tensors = vec![bad_ot.to_owned()];
            assert!(
                cfg.validate_parameters().is_err(),
                "override_tensors '{bad_ot}' must be rejected"
            );
        }

        let mut ok_cfg = EngineConfig::new("m.gguf");
        ok_cfg.override_tensors = vec![
            ".ffn_.*_exps.=CPU".to_owned(),
            r"blk\.[0-9]+\.ffn_(gate|up|down)_exps\.weight=Vulkan0".to_owned(),
        ];
        assert!(ok_cfg.validate_parameters().is_ok());

        // Unknown / extra_args fields must be rejected during JSON deserialization.
        let payload_with_extra_args = r#"{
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
            "extra_args": ["--host", "0.0.0.0"]
        }"#;
        assert!(serde_json::from_str::<EngineConfig>(payload_with_extra_args).is_err());
    }

    #[test]
    fn build_command_resolves_no_op_offload_from_catalog_and_omits_when_unsupported() {
        let mut cfg = EngineConfig::new("model.gguf");
        cfg.gpu_layers = Some(0);
        cfg.no_op_offload = true;

        let supported = parse_llama_help(
            "  -m, --model FNAME\n  --host HOST\n  --port PORT\n  -ngl, --n-gpu-layers N\n  --op-offload, --no-op-offload   whether to offload host tensor ops\n",
        );
        let built = build_command("llama-server", &cfg, Some(&supported)).expect("build supported");
        assert!(built.args.contains(&"--no-op-offload".to_owned()));
        assert!(built.omitted_flags.is_empty());

        let unsupported = parse_llama_help(
            "  -m, --model FNAME\n  --host HOST\n  --port PORT\n  -ngl, --n-gpu-layers N\n",
        );
        let built_missing =
            build_command("llama-server", &cfg, Some(&unsupported)).expect("build unsupported");
        assert!(!built_missing.args.contains(&"--no-op-offload".to_owned()));
        assert!(
            built_missing
                .omitted_flags
                .iter()
                .any(|w| w.param == "no_op_offload"),
            "expected omitted warning for unsupported no_op_offload: {:?}",
            built_missing.omitted_flags
        );
    }

    #[test]
    fn build_command_resolves_metrics_from_catalog_and_omits_when_unsupported() {
        let mut cfg = EngineConfig::new("model.gguf");
        cfg.metrics = true;

        let supported = parse_llama_help(
            "  -m, --model FNAME\n  --host HOST\n  --port PORT\n  --metrics   enable prometheus compatible metrics endpoint\n",
        );
        let built = build_command("llama-server", &cfg, Some(&supported)).expect("build supported");
        assert!(built.args.contains(&"--metrics".to_owned()));
        assert!(built.omitted_flags.is_empty());

        let unsupported = parse_llama_help("  -m, --model FNAME\n  --host HOST\n  --port PORT\n");
        let built_missing =
            build_command("llama-server", &cfg, Some(&unsupported)).expect("build unsupported");
        assert!(!built_missing.args.contains(&"--metrics".to_owned()));
        assert!(
            built_missing
                .omitted_flags
                .iter()
                .any(|w| w.param == "metrics")
        );
    }
}
