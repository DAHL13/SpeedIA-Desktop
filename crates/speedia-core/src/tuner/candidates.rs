use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::gguf::ModelInfo;
use crate::hardware::{HardwareFingerprint, PowerState};
use crate::planner::MemoryPlan;

use super::types::TunerOptions;
use super::{DEFAULT_REPETITIONS, DEFAULT_TRIAL_TIMEOUT_SECS, MAX_TRIAL_TIMEOUT_SECS};

/// Weighted token work `(n_prompt + 4 * n_gen) * (repetitions + 1)` of the standard desktop
/// benchmark workload (`p=512, n=128, r=3` plus 1 discarded warmup run).
const STANDARD_WORKLOAD_WEIGHT: u128 = (512 + 4 * 128) * (3 + 1);

/// Workload sizing for `llama-bench` runs (longer runs on battery/laptops to expose throttling).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BenchWorkload {
    pub n_prompt: u32,
    pub n_gen: u32,
    pub repetitions: u32,
    pub extended_for_throttling: bool,
}

impl BenchWorkload {
    /// Derives prompt/gen token counts and repetitions from hardware power/form-factor and options.
    pub fn for_hardware(hardware: &HardwareFingerprint, options: &TunerOptions) -> Self {
        let on_battery = matches!(
            hardware.power.as_option().copied(),
            Some(PowerState::Battery)
        );
        let mobile_cpu = hardware
            .cpu
            .model
            .as_option()
            .is_some_and(|name| is_likely_mobile_cpu(name));
        let has_dedicated_gpu = hardware.best_dedicated_gpu().is_some();

        let (default_p, default_n, extended) = if on_battery || options.extended_thermal_test {
            (1024, 256, true)
        } else if mobile_cpu && !has_dedicated_gpu {
            (768, 192, true)
        } else {
            (512, 128, false)
        };

        Self {
            n_prompt: options.n_prompt_override.unwrap_or(default_p).max(16),
            n_gen: options.n_gen_override.unwrap_or(default_n).max(8),
            repetitions: options
                .repetitions_override
                .unwrap_or(DEFAULT_REPETITIONS)
                .max(1),
            extended_for_throttling: extended,
        }
    }

    /// Computes the per-trial timeout (in seconds) scaled to this workload's token/repetition count.
    ///
    /// - Standard `(512, 128, r=3)` returns [`DEFAULT_TRIAL_TIMEOUT_SECS`] (`120s`).
    /// - Mobile iGPU `(768, 192, r=3)` returns `180s`.
    /// - Extended thermal / battery `(1024, 256, r=3)` returns `240s`.
    /// - Always clamped to `[DEFAULT_TRIAL_TIMEOUT_SECS, MAX_TRIAL_TIMEOUT_SECS]`.
    pub fn trial_timeout_secs(&self) -> u64 {
        let prompt = u128::from(self.n_prompt);
        let gen_weighted = u128::from(self.n_gen).saturating_mul(4);
        let runs = u128::from(self.repetitions).saturating_add(1);
        let weight = prompt.saturating_add(gen_weighted).saturating_mul(runs);
        let scaled = weight
            .saturating_mul(u128::from(DEFAULT_TRIAL_TIMEOUT_SECS))
            .saturating_add(STANDARD_WORKLOAD_WEIGHT - 1)
            / STANDARD_WORKLOAD_WEIGHT;
        let secs = u64::try_from(scaled).unwrap_or(MAX_TRIAL_TIMEOUT_SECS);
        secs.clamp(DEFAULT_TRIAL_TIMEOUT_SECS, MAX_TRIAL_TIMEOUT_SECS)
    }
}

fn is_likely_mobile_cpu(model: &str) -> bool {
    let upper = model.to_ascii_uppercase();
    if upper.contains("MOBILE") || upper.contains("LAPTOP") {
        return true;
    }
    upper
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| {
            if tok.len() >= 4 && tok.chars().any(|c| c.is_ascii_digit()) {
                tok.ends_with('U')
                    || tok.ends_with('P')
                    || tok.ends_with('H')
                    || tok.ends_with("HS")
                    || tok.ends_with("HX")
            } else {
                false
            }
        })
}

/// Generates up to 3 focused thread candidates around the heuristic:
/// half physical cores, the heuristic thread count (`phys` on AC or `2/3 * phys` on battery),
/// and logical cores.
pub fn thread_candidates(hardware: &HardwareFingerprint) -> Vec<u32> {
    let phys = hardware
        .cpu
        .physical_cores
        .as_option()
        .copied()
        .map(|n| n as u32)
        .filter(|&n| n > 0)
        .unwrap_or(4);
    let logical = hardware
        .cpu
        .logical_cores
        .as_option()
        .copied()
        .map(|n| n as u32)
        .filter(|&n| n >= phys)
        .unwrap_or(phys);
    let on_battery = matches!(
        hardware.power.as_option().copied(),
        Some(PowerState::Battery)
    );
    let heuristic = if on_battery {
        ((phys * 2) / 3).max(1)
    } else {
        phys
    };

    let mut selected = BTreeSet::new();
    selected.insert((phys / 2).max(1));
    selected.insert(heuristic);
    selected.insert(logical.max(1));
    selected.into_iter().take(3).collect()
}

/// Generates GPU layer candidates (`max_fitting`, `max_fitting / 2`, `0`) when a GPU backend exists.
///
/// Orders full offload (`max_fitting`) first; Step 2 evaluates all three regimes (full offload,
/// hybrid, and CPU-only `-ngl 0`) without early-stop pruning so neither full GPU offload nor
/// CPU-only is silently skipped.
pub fn gpu_layers_candidates(
    hardware: &HardwareFingerprint,
    model: &ModelInfo,
    plan: &MemoryPlan,
    bench_backends: &[String],
) -> Vec<u32> {
    let has_gpu_backend = !bench_backends.is_empty()
        && bench_backends
            .iter()
            .any(|b| !b.eq_ignore_ascii_case("cpu"));
    let hw_has_gpu_backend = hardware.gpus.iter().any(|g| {
        g.backend
            .as_option()
            .is_some_and(|b| !b.eq_ignore_ascii_case("cpu"))
    });

    if !has_gpu_backend && !hw_has_gpu_backend {
        return Vec::new();
    }

    let max_fitting = match plan.recommendations.suggested_gpu_layers {
        Some(n) if n > 0 => n,
        Some(_) => 0,
        None => {
            if hardware.best_integrated_gpu().is_some() && plan.fits {
                model.metadata.n_layer.max(1)
            } else {
                0
            }
        }
    };

    if max_fitting == 0 {
        return Vec::new();
    }

    let mut out = Vec::with_capacity(3);
    for candidate in [max_fitting, (max_fitting / 2).max(1), 0] {
        if !out.contains(&candidate) {
            out.push(candidate);
        }
    }
    out
}

/// Generates batch/ubatch candidates (`1024, 512, 256, 128, 2048`) capped by `limit`.
///
/// Orders `1024` and `512` ahead of smaller batches and `2048` (which matches the llama.cpp and
/// heuristic default) so early-stopping after two consecutive non-improving trials explores the
/// most plausible alternatives first and never prunes `-b 512`.
pub fn batch_candidates(limit: u32) -> Vec<u32> {
    let base = [1024_u32, 512, 256, 128, 2048];
    let filtered: Vec<u32> = base.into_iter().filter(|&v| v <= limit).collect();
    if filtered.is_empty() {
        vec![limit.clamp(1, 512)]
    } else {
        filtered
    }
}

/// Computes a stable SHA-256 fingerprint over non-volatile host hardware fields.
///
/// Volatile metrics such as `available_bytes` and `vram_free_bytes` are intentionally excluded
/// so cache entries remain valid across normal desktop memory fluctuations.
pub fn compute_hardware_hash(hardware: &HardwareFingerprint) -> String {
    let mut hasher = Sha256::new();
    hasher.update(
        hardware
            .cpu
            .model
            .as_option()
            .map_or("unknown", String::as_str)
            .as_bytes(),
    );
    hasher.update(b"|");
    hasher.update(hardware.cpu.arch.as_bytes());
    hasher.update(b"|");
    hasher.update(
        hardware
            .cpu
            .physical_cores
            .as_option()
            .copied()
            .unwrap_or(0)
            .to_string()
            .as_bytes(),
    );
    hasher.update(b"|");
    hasher.update(
        hardware
            .cpu
            .logical_cores
            .as_option()
            .copied()
            .unwrap_or(0)
            .to_string()
            .as_bytes(),
    );
    let mut simd = hardware.cpu.instruction_sets.clone();
    simd.sort();
    for inst in simd {
        hasher.update(b",");
        hasher.update(inst.as_bytes());
    }
    hasher.update(b"|ram=");
    hasher.update(
        hardware
            .ram
            .total_bytes
            .as_option()
            .copied()
            .unwrap_or(0)
            .to_string()
            .as_bytes(),
    );
    hasher.update(b",");
    hasher.update(
        hardware
            .ram
            .speed_mts
            .as_option()
            .copied()
            .unwrap_or(0)
            .to_string()
            .as_bytes(),
    );
    hasher.update(b",");
    hasher.update(
        hardware
            .ram
            .channels
            .as_option()
            .copied()
            .unwrap_or(0)
            .to_string()
            .as_bytes(),
    );

    let mut gpu_strs: Vec<String> = hardware
        .gpus
        .iter()
        .map(|g| {
            format!(
                "{}:{:?}:{}:{}",
                g.name,
                g.kind,
                g.vram_total_bytes.as_option().copied().unwrap_or(0),
                g.backend.as_option().map_or("unknown", String::as_str)
            )
        })
        .collect();
    gpu_strs.sort();
    for gs in gpu_strs {
        hasher.update(b"|gpu=");
        hasher.update(gs.as_bytes());
    }
    hasher.update(b"|os=");
    hasher.update(hardware.os.family.as_bytes());

    let digest = hasher.finalize();
    hex_encode(&digest)
}

pub(super) fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub(super) fn normalize_backends(backends: &[String]) -> Vec<String> {
    let mut out: Vec<String> = backends
        .iter()
        .map(|b| b.trim().to_ascii_lowercase())
        .filter(|b| !b.is_empty())
        .collect();
    out.sort();
    out.dedup();
    out
}

pub(super) fn format_workload_signature(workload: &BenchWorkload) -> String {
    format!(
        "p={}:n={}:r={}:ext={}",
        workload.n_prompt,
        workload.n_gen,
        workload.repetitions,
        u8::from(workload.extended_for_throttling)
    )
}

pub(super) fn hash_length_prefixed(hasher: &mut Sha256, tag: &[u8], value: &[u8]) {
    hasher.update(tag);
    hasher.update((value.len() as u64).to_le_bytes());
    hasher.update(value);
}
