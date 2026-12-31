use serde::{Deserialize, Serialize};

use crate::catalog::ParamCatalog;
use crate::engine_config::{
    EngineConfig, FlashAttnFlagStyle, FlashAttnMode, SupportedFlags, parse_llama_help,
};
use crate::planner::KvCacheType;

use super::candidates::BenchWorkload;

/// Runtime capabilities detected from `llama-bench --help`, `--version`, and `--list-devices`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BenchCapabilities {
    pub version: Option<String>,
    pub supported_flags: SupportedFlags,
    pub has_no_warmup: bool,
    pub has_offline: bool,
    pub has_load_mode: bool,
    pub has_mmap_flag: bool,
    pub flash_attn_numeric: bool,
    #[serde(default)]
    pub no_op_offload_numeric: bool,
    pub backends: Vec<String>,
}

impl BenchCapabilities {
    /// Parses `llama-bench --help` output alongside optional `--version` and backend names.
    pub fn from_help(help_text: &str, version: Option<String>, backends: Vec<String>) -> Self {
        let supported_flags = parse_llama_help(help_text);
        let flash_attn_numeric = help_text.lines().any(|line| {
            let trimmed = line.trim_start();
            trimmed.starts_with('-')
                && (trimmed.contains("-fa") || trimmed.contains("--flash-attn"))
                && trimmed.contains("0|1")
        });
        let no_op_aliases: Vec<&str> = ParamCatalog::default_catalog()
            .get("no_op_offload")
            .map(|spec| spec.aliases.iter().map(String::as_str).collect())
            .unwrap_or_default();
        let no_op_offload_numeric = help_text.lines().any(|line| {
            let trimmed = line.trim_start();
            trimmed.starts_with('-')
                && no_op_aliases.iter().any(|alias| trimmed.contains(alias))
                && trimmed.contains("0|1")
        });

        Self {
            version,
            has_no_warmup: supported_flags.supports("--no-warmup"),
            has_offline: supported_flags.supports("--offline"),
            has_load_mode: supported_flags.supports("--load-mode")
                || supported_flags.supports("-lm"),
            has_mmap_flag: supported_flags.supports("--mmap")
                || supported_flags.supports("--no-mmap"),
            flash_attn_numeric,
            no_op_offload_numeric,
            supported_flags,
            backends,
        }
    }

    /// Returns the supported CLI flag for catalog parameter `no_op_offload` if advertised.
    pub fn resolve_no_op_offload_flag(&self) -> Option<String> {
        let spec = ParamCatalog::default_catalog().get("no_op_offload")?;
        if self.supported_flags.supports(&spec.flag) {
            return Some(spec.flag.clone());
        }
        spec.aliases
            .iter()
            .find(|alias| self.supported_flags.supports(alias))
            .cloned()
    }

    /// Returns `true` if `llama-bench` advertises the catalog `no_op_offload` flag.
    pub fn supports_no_op_offload(&self) -> bool {
        self.resolve_no_op_offload_flag().is_some()
    }

    /// Returns `true` if `llama-bench` supports KV cache quantization flags (`-ctk`/`-ctv`).
    pub fn supports_kv_cache_type(&self) -> bool {
        (self.supported_flags.supports("-ctk") || self.supported_flags.supports("--cache-type-k"))
            && (self.supported_flags.supports("-ctv")
                || self.supported_flags.supports("--cache-type-v"))
    }

    /// Returns `true` if `llama-bench` supports Flash Attention (`-fa` / `--flash-attn`).
    pub fn supports_flash_attn(&self) -> bool {
        self.supported_flags.supports("-fa") || self.supported_flags.supports("--flash-attn")
    }
}

/// Parameters for a single `llama-bench` invocation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BenchRunParams {
    pub model_path: String,
    pub threads: Option<u32>,
    pub gpu_layers: Option<u32>,
    pub batch_size: Option<u32>,
    pub ubatch_size: Option<u32>,
    pub flash_attn: Option<FlashAttnMode>,
    pub cache_type_k: Option<KvCacheType>,
    pub cache_type_v: Option<KvCacheType>,
    pub no_mmap: bool,
    pub mlock: bool,
    #[serde(default)]
    pub no_op_offload: bool,
    #[serde(default)]
    pub cpu_moe: bool,
    pub n_cpu_moe: Option<u32>,
    #[serde(default)]
    pub fallback_cpu_moe_layers: Option<u32>,
    pub override_tensors: Vec<String>,
    pub n_prompt: u32,
    pub n_gen: u32,
    pub repetitions: u32,
    pub n_depth: u32,
}

impl BenchRunParams {
    /// Builds [`BenchRunParams`] from an [`EngineConfig`] and workload parameters.
    pub fn from_config(config: &EngineConfig, workload: &BenchWorkload) -> Self {
        Self::from_config_with_layers(config, workload, None)
    }

    /// Builds [`BenchRunParams`] from an [`EngineConfig`], workload, and optional model layer count
    /// (used to fall back to `-ncmoe <n_layer>` when `llama-bench` lacks `--cpu-moe`).
    pub fn from_config_with_layers(
        config: &EngineConfig,
        workload: &BenchWorkload,
        model_n_layers: Option<u32>,
    ) -> Self {
        Self {
            model_path: config.model_path.clone(),
            threads: config.threads,
            gpu_layers: config.gpu_layers,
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
            fallback_cpu_moe_layers: model_n_layers,
            override_tensors: config.override_tensors.clone(),
            n_prompt: workload.n_prompt.max(1),
            n_gen: workload.n_gen.max(1),
            repetitions: workload.repetitions.max(1),
            n_depth: 0,
        }
    }
}

/// Builds the argument vector (excluding binary path) for `llama-bench`.
pub fn build_llama_bench_args(
    params: &BenchRunParams,
    caps: Option<&BenchCapabilities>,
    skip_builtin_warmup: bool,
) -> Vec<String> {
    let mut args = vec![
        "-m".to_owned(),
        params.model_path.clone(),
        "-o".to_owned(),
        "json".to_owned(),
        "-r".to_owned(),
        params.repetitions.max(1).to_string(),
        "-p".to_owned(),
        params.n_prompt.max(1).to_string(),
        "-n".to_owned(),
        params.n_gen.max(1).to_string(),
    ];

    if params.n_depth > 0 {
        args.push("-d".to_owned());
        args.push(params.n_depth.to_string());
    }

    if skip_builtin_warmup && caps.is_some_and(|c| c.has_no_warmup) {
        args.push("--no-warmup".to_owned());
    }
    if caps.is_some_and(|c| c.has_offline) {
        args.push("--offline".to_owned());
    }

    let supports = |short: &str, long: &str| -> Option<String> {
        match caps {
            None => Some(short.to_owned()),
            Some(c) => {
                if c.supported_flags.supports(short) {
                    Some(short.to_owned())
                } else if c.supported_flags.supports(long) {
                    Some(long.to_owned())
                } else {
                    None
                }
            }
        }
    };

    if let Some(t) = params.threads
        && let Some(flag) = supports("-t", "--threads")
    {
        args.push(flag);
        args.push(t.to_string());
    }

    if let Some(ngl) = params.gpu_layers
        && let Some(flag) = supports("-ngl", "--n-gpu-layers")
    {
        args.push(flag);
        args.push(ngl.to_string());
    }

    if let Some(b) = params.batch_size
        && let Some(flag) = supports("-b", "--batch-size")
    {
        args.push(flag);
        args.push(b.to_string());
    }

    if let Some(ub) = params.ubatch_size
        && let Some(flag) = supports("-ub", "--ubatch-size")
    {
        args.push(flag);
        args.push(ub.to_string());
    }

    if let Some(fa) = params.flash_attn
        && let Some(flag) = supports("-fa", "--flash-attn")
    {
        let numeric = caps.is_some_and(|c| c.flash_attn_numeric);
        if numeric {
            match fa {
                FlashAttnMode::On => {
                    args.push(flag);
                    args.push("1".to_owned());
                }
                FlashAttnMode::Off => {
                    args.push(flag);
                    args.push("0".to_owned());
                }
                FlashAttnMode::Auto => {}
            }
        } else if caps
            .is_some_and(|c| c.supported_flags.flash_attn_style == FlashAttnFlagStyle::BooleanFlag)
        {
            if fa == FlashAttnMode::On {
                args.push(flag);
            }
        } else {
            args.push(flag);
            args.push(fa.llama_flag_value().to_owned());
        }
    }

    if let Some(ctk) = params.cache_type_k
        && let Some(flag) = supports("-ctk", "--cache-type-k")
    {
        args.push(flag);
        args.push(ctk.llama_flag_value().to_owned());
    }
    if let Some(ctv) = params.cache_type_v
        && let Some(flag) = supports("-ctv", "--cache-type-v")
    {
        args.push(flag);
        args.push(ctv.llama_flag_value().to_owned());
    }

    if params.no_mmap || params.mlock {
        if let Some(lm_flag) = supports("-lm", "--load-mode") {
            let mode = match (params.no_mmap, params.mlock) {
                (true, true) => "mlock",
                (true, false) => "none",
                (false, true) => "mmap+mlock",
                (false, false) => "auto",
            };
            args.push(lm_flag);
            args.push(mode.to_owned());
        } else if params.no_mmap && caps.is_some_and(|c| c.supported_flags.supports("--mmap")) {
            args.push("--mmap".to_owned());
            args.push("0".to_owned());
        } else if params.no_mmap && caps.is_some_and(|c| c.supported_flags.supports("--no-mmap")) {
            args.push("--no-mmap".to_owned());
        }
    }

    if params.no_op_offload
        && let Some(spec) = ParamCatalog::default_catalog().get("no_op_offload")
    {
        match caps {
            Some(c) => {
                if let Some(flag) = c.resolve_no_op_offload_flag() {
                    args.push(flag);
                    if c.no_op_offload_numeric {
                        args.push("1".to_owned());
                    }
                }
            }
            None => {
                args.push(spec.flag.clone());
                args.push("1".to_owned());
            }
        }
    }

    if let Some(ncmoe) = params.n_cpu_moe {
        if let Some(flag) = supports("-ncmoe", "--n-cpu-moe") {
            args.push(flag);
            args.push(ncmoe.to_string());
        }
    } else if params.cpu_moe {
        let has_cpu_moe = match caps {
            None => Some("--cpu-moe".to_owned()),
            Some(c) => {
                if c.supported_flags.supports("--cpu-moe") {
                    Some("--cpu-moe".to_owned())
                } else if c.supported_flags.supports("-cmoe") {
                    Some("-cmoe".to_owned())
                } else {
                    None
                }
            }
        };
        if let Some(flag) = has_cpu_moe {
            args.push(flag);
        } else if let Some(flag) = supports("-ncmoe", "--n-cpu-moe") {
            let layers = params
                .fallback_cpu_moe_layers
                .filter(|&n| n > 0)
                .unwrap_or(999);
            args.push(flag);
            args.push(layers.to_string());
        }
    }

    for rule in &params.override_tensors {
        let trimmed = rule.trim();
        if !trimmed.is_empty()
            && let Some(flag) = supports("-ot", "--override-tensor")
        {
            args.push(flag);
            args.push(trimmed.to_owned());
        }
    }

    args
}
