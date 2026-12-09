use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use serde::Serialize;
use speedia_core::gguf::{ModelInfo, read_model_info};
use speedia_core::hardware::{Detected, GpuKind, HardwareFingerprint, PowerState};
use speedia_core::planner::{
    FitStatus, KvCacheType, KvValidationComparison, MemoryPlan, PlanRequest, compare_kv_estimate,
    parse_llama_kv_cache_log, plan_memory,
};
use speedia_core::{APP_NAME, APP_VERSION};
use speedia_engine::{discover_llama_binary, probe_engine_devices, probe_fit_capability};
use speedia_platform::{current_platform, detect_hardware};

#[derive(Debug, Parser)]
#[command(name = "speedia-cli", version, about = "SpeedIA development CLI")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliKvType {
    F16,
    Q8_0,
    Q4_0,
}

impl From<CliKvType> for KvCacheType {
    fn from(value: CliKvType) -> Self {
        match value {
            CliKvType::F16 => Self::F16,
            CliKvType::Q8_0 => Self::Q8_0,
            CliKvType::Q4_0 => Self::Q4_0,
        }
    }
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Inspect application version and active platform adapter.
    Info,
    /// Detect host CPU, RAM, GPU, OS, and power source.
    Detect {
        /// Output machine-readable JSON instead of human-readable text.
        #[arg(long)]
        json: bool,
        /// Optional path to a llama.cpp binary for --list-devices GPU probing.
        #[arg(long)]
        engine_bin: Option<PathBuf>,
    },
    /// Estimate memory requirements and alternatives for a GGUF model.
    Plan {
        /// Path to the local GGUF model file.
        model: PathBuf,
        /// Target context size in tokens (defaults to min(model_ctx, 4096)).
        #[arg(long)]
        ctx: Option<u32>,
        /// KV cache precision.
        #[arg(long, value_enum, default_value = "f16")]
        kv_type: CliKvType,
        /// Output machine-readable JSON instead of human-readable text.
        #[arg(long)]
        json: bool,
        /// Optional path to a llama.cpp binary for --list-devices GPU probing.
        #[arg(long)]
        engine_bin: Option<PathBuf>,
        /// Optional llama.cpp log file to compare reported KV cache size against estimate.
        #[arg(long)]
        compare_log: Option<PathBuf>,
    },
    /// Benchmark engine configurations on a model (implemented in Stage 5).
    Bench {
        /// Path to the local GGUF model file.
        model: PathBuf,
    },
    /// Launch the inference engine with a model (implemented in Stage 2).
    Run {
        /// Path to the local GGUF model file.
        model: PathBuf,
    },
}

#[derive(Debug, Serialize)]
struct PlanJsonOutput {
    hardware: HardwareFingerprint,
    model: ModelInfo,
    plan: MemoryPlan,
    kv_validation: Option<KvValidationComparison>,
}

fn gather_hardware(engine_bin: Option<&Path>) -> HardwareFingerprint {
    let platform = current_platform();
    let discovered = discover_llama_binary(engine_bin);
    let engine_devices = discovered
        .as_deref()
        .and_then(|bin| match probe_engine_devices(bin) {
            Ok(devices) => Some(devices),
            Err(err) => {
                eprintln!(
                    "Note: engine device probe failed for '{}': {err}",
                    bin.display()
                );
                None
            }
        });

    if let Some(explicit) = engine_bin
        && discovered.is_none()
    {
        eprintln!(
            "Note: specified engine binary '{}' was not found; falling back to OS GPU detection.",
            explicit.display()
        );
    }

    detect_hardware(platform.as_ref(), engine_devices.as_deref())
}

fn run_command(cli: Cli) -> ExitCode {
    let platform = current_platform();
    match cli.command {
        Command::Info => {
            println!("{APP_NAME} v{APP_VERSION}");
            println!(
                "Platform: {} (supported: {}, tray: {})",
                platform.name(),
                platform.is_supported(),
                platform.supports_tray()
            );
            ExitCode::SUCCESS
        }
        Command::Detect { json, engine_bin } => {
            let hardware = gather_hardware(engine_bin.as_deref());
            if json {
                match serde_json::to_string_pretty(&hardware) {
                    Ok(serialized) => println!("{serialized}"),
                    Err(err) => {
                        eprintln!("Failed to serialize hardware fingerprint: {err}");
                        return ExitCode::FAILURE;
                    }
                }
            } else {
                print_hardware(&hardware);
                if let Some(bin) = discover_llama_binary(engine_bin.as_deref()) {
                    let fit = probe_fit_capability(&bin);
                    println!(
                        "Engine fit support: --fit={} | llama-fit-params={}",
                        fit.has_fit_flag,
                        fit.fit_params_binary
                            .as_ref()
                            .map(|p| p.display().to_string())
                            .unwrap_or_else(|| "not found".to_owned())
                    );
                }
            }
            ExitCode::SUCCESS
        }
        Command::Plan {
            model,
            ctx,
            kv_type,
            json,
            engine_bin,
            compare_log,
        } => {
            let model_info = match read_model_info(&model) {
                Ok(info) => info,
                Err(err) => {
                    eprintln!("Error reading model '{}': {err}", model.display());
                    return ExitCode::FAILURE;
                }
            };

            let hardware = gather_hardware(engine_bin.as_deref());
            let request = PlanRequest {
                target_ctx: ctx,
                kv_cache_type: kv_type.into(),
                goal: None,
            };
            let plan = plan_memory(&hardware, &model_info, &request);

            let kv_validation = if let Some(log_path) = compare_log {
                match std::fs::read_to_string(&log_path) {
                    Ok(content) => match parse_llama_kv_cache_log(&content) {
                        Some(reported) => {
                            let estimated = plan
                                .ram
                                .kv_cache_bytes
                                .saturating_add(plan.vram.as_ref().map_or(0, |v| v.kv_cache_bytes));
                            Some(compare_kv_estimate(estimated, reported))
                        }
                        None => {
                            eprintln!(
                                "Warning: no KV cache size line found in '{}'.",
                                log_path.display()
                            );
                            None
                        }
                    },
                    Err(err) => {
                        eprintln!("Error reading log '{}': {err}", log_path.display());
                        return ExitCode::FAILURE;
                    }
                }
            } else {
                None
            };

            if json {
                let output = PlanJsonOutput {
                    hardware,
                    model: model_info,
                    plan,
                    kv_validation,
                };
                match serde_json::to_string_pretty(&output) {
                    Ok(serialized) => println!("{serialized}"),
                    Err(err) => {
                        eprintln!("Failed to serialize plan output: {err}");
                        return ExitCode::FAILURE;
                    }
                }
            } else {
                print_plan(&hardware, &model_info, &plan, kv_validation.as_ref());
            }
            ExitCode::SUCCESS
        }
        Command::Bench { model } => {
            println!(
                "Auto-tuning benchmark for '{}' is scheduled for Stage 5.",
                model.display()
            );
            ExitCode::SUCCESS
        }
        Command::Run { model } => {
            println!(
                "Engine launch for '{}' is scheduled for Stage 2.",
                model.display()
            );
            ExitCode::SUCCESS
        }
    }
}

fn print_hardware(hw: &HardwareFingerprint) {
    println!("=== SpeedIA Hardware Detection ({}) ===", hw.schema);
    println!("CPU: {} ({})", fmt_detected(&hw.cpu.model), hw.cpu.arch);
    println!(
        "  Cores: {} physical / {} logical",
        fmt_detected(&hw.cpu.physical_cores),
        fmt_detected(&hw.cpu.logical_cores)
    );
    println!(
        "  SIMD: {}",
        if hw.cpu.instruction_sets.is_empty() {
            "none reported".to_owned()
        } else {
            hw.cpu.instruction_sets.join(", ")
        }
    );

    println!(
        "RAM: {} total | {} available",
        fmt_detected_bytes(&hw.ram.total_bytes),
        fmt_detected_bytes(&hw.ram.available_bytes)
    );
    println!(
        "  Modules: {} | Type: {} | Speed: {} | Channels: {}",
        fmt_detected(&hw.ram.module_count),
        fmt_detected(&hw.ram.memory_type),
        fmt_detected_unit(&hw.ram.speed_mts, "MT/s"),
        fmt_detected(&hw.ram.channels)
    );

    if hw.gpus.is_empty() {
        println!("GPUs: none detected");
    } else {
        println!("GPUs ({}):", hw.gpus.len());
        for (idx, gpu) in hw.gpus.iter().enumerate() {
            let kind = match gpu.kind {
                GpuKind::Integrated => "Integrated",
                GpuKind::Dedicated => "Dedicated",
                GpuKind::Unknown => "Unknown",
            };
            println!(
                "  [{idx}] {} ({kind}) | VRAM: {} (free: {}) | Shared: {} | Backend: {}",
                gpu.name,
                fmt_detected_bytes(&gpu.vram_total_bytes),
                fmt_detected_bytes(&gpu.vram_free_bytes),
                fmt_detected_bytes(&gpu.shared_memory_bytes),
                fmt_detected(&gpu.backend)
            );
        }
    }
    if let Some(note) = &hw.gpu_detection_note {
        println!("  GPU Note: {note}");
    }

    println!(
        "OS: {} ({}) [version: {}]",
        fmt_detected(&hw.os.name),
        hw.os.family,
        fmt_detected(&hw.os.version)
    );
    println!(
        "Power: {}",
        match &hw.power {
            Detected::Known {
                value: PowerState::Ac,
            } => "AC power".to_owned(),
            Detected::Known {
                value: PowerState::Battery,
            } => "Battery".to_owned(),
            Detected::Unknown { reason } => format!("Unknown ({reason})"),
        }
    );
}

fn print_plan(
    hw: &HardwareFingerprint,
    model: &ModelInfo,
    plan: &MemoryPlan,
    kv_validation: Option<&KvValidationComparison>,
) {
    println!("=== SpeedIA Memory Plan ({}) ===", plan.schema);
    println!(
        "Model: {} | Arch: {} | Quant: {} | Size: {}",
        model.metadata.name.as_deref().unwrap_or(&model.path),
        model.metadata.architecture,
        model.metadata.quantization.display_name(),
        fmt_bytes(model.file_size_bytes)
    );
    println!(
        "  Layers: {} | Embd: {} | Heads (Q/KV): {}/{} | Model Max Ctx: {} | MoE: {}",
        model.metadata.n_layer,
        model.metadata.n_embd,
        model.metadata.n_head,
        model.metadata.n_head_kv,
        model.metadata.context_length,
        model
            .metadata
            .expert_count
            .map(|e| format!(
                "{e} experts ({} active)",
                model.metadata.expert_used_count.unwrap_or(0)
            ))
            .unwrap_or_else(|| "no".to_owned())
    );
    println!(
        "Host: {} | RAM avail: {}",
        fmt_detected(&hw.cpu.model),
        fmt_detected_bytes(&hw.ram.available_bytes)
    );

    let verdict = match plan.status {
        FitStatus::Fits => "FITS",
        FitStatus::FitsTight => "FITS (TIGHT)",
        FitStatus::DoesNotFit => "DOES NOT FIT",
    };
    println!(
        "Verdict: {verdict} | Target Ctx: {} | Max Fitting Ctx: {} | KV Type: {}",
        plan.target_ctx,
        plan.max_context_tokens,
        plan.kv_cache_type.llama_flag_value()
    );

    println!(
        "RAM Breakdown: required {} / budget {} (available {}, OS reserve {})",
        fmt_bytes(plan.ram.required_bytes),
        fmt_bytes(plan.ram.budget_bytes),
        fmt_bytes(plan.ram.available_bytes),
        fmt_bytes(plan.ram.os_reserve_bytes)
    );
    println!(
        "  Weights: {} | KV Cache{}: {} | Compute Buffers: {}",
        fmt_bytes(plan.ram.model_weights_bytes),
        if plan.kv_is_upper_bound {
            " (upper bound)"
        } else {
            ""
        },
        fmt_bytes(plan.ram.kv_cache_bytes),
        fmt_bytes(plan.ram.compute_buffers_bytes)
    );

    if let Some(vram) = &plan.vram {
        println!(
            "VRAM Breakdown ({}): required {} / budget {} | Layers: {}/{}",
            vram.gpu_name,
            fmt_bytes(vram.required_bytes),
            fmt_bytes(vram.budget_bytes),
            vram.layers_offloaded,
            vram.total_layers
        );
        println!(
            "  Weights: {} | KV Cache: {} | Compute Buffers: {}",
            fmt_bytes(vram.model_weights_bytes),
            fmt_bytes(vram.kv_cache_bytes),
            fmt_bytes(vram.compute_buffers_bytes)
        );
    }

    println!(
        "Recommendations: mmap={} | mlock={} | gpu_layers={} | cpu_moe={}",
        plan.recommendations.suggested_mmap,
        plan.recommendations.suggested_mlock,
        plan.recommendations
            .suggested_gpu_layers
            .map_or_else(|| "n/a".to_owned(), |l| l.to_string()),
        plan.recommendations.suggested_cpu_moe
    );

    if !plan.warnings.is_empty() {
        println!("Warnings:");
        for w in &plan.warnings {
            println!("  - {}", w.message);
        }
    }

    if !plan.alternatives.is_empty() {
        println!("Alternatives (ordered):");
        for (idx, alt) in plan.alternatives.iter().enumerate() {
            let fits_tag = if alt.fits { "FITS" } else { "NO FIT" };
            let vram_part = alt
                .estimated_vram_required_bytes
                .map(|b| format!(", VRAM {}", fmt_bytes(b)))
                .unwrap_or_default();
            println!(
                "  {}. [{}] {} (RAM {}{vram_part})",
                idx + 1,
                fits_tag,
                alt.label,
                fmt_bytes(alt.estimated_ram_required_bytes)
            );
        }
    }

    if let Some(cmp) = kv_validation {
        println!(
            "KV Log Validation: estimated {} vs reported {} (delta {:+} bytes / {:.1}%, within_tolerance={})",
            fmt_bytes(cmp.estimated_bytes),
            fmt_bytes(cmp.reported_bytes),
            cmp.delta_bytes,
            cmp.delta_percent,
            cmp.within_tolerance
        );
    }
}

fn fmt_detected<T: std::fmt::Display>(val: &Detected<T>) -> String {
    match val {
        Detected::Known { value } => value.to_string(),
        Detected::Unknown { reason } => format!("Unknown ({reason})"),
    }
}

fn fmt_detected_unit<T: std::fmt::Display>(val: &Detected<T>, unit: &str) -> String {
    match val {
        Detected::Known { value } => format!("{value} {unit}"),
        Detected::Unknown { reason } => format!("Unknown ({reason})"),
    }
}

fn fmt_detected_bytes(val: &Detected<u64>) -> String {
    match val {
        Detected::Known { value } => fmt_bytes(*value),
        Detected::Unknown { reason } => format!("Unknown ({reason})"),
    }
}

fn fmt_bytes(bytes: u64) -> String {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const KIB: f64 = 1024.0;

    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    run_command(cli)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_stage1_subcommands_and_flags() {
        let info = Cli::try_parse_from(["speedia-cli", "info"]).expect("parse info");
        assert!(matches!(info.command, Command::Info));

        let detect =
            Cli::try_parse_from(["speedia-cli", "detect", "--json"]).expect("parse detect");
        assert!(matches!(
            detect.command,
            Command::Detect {
                json: true,
                engine_bin: None
            }
        ));

        let plan = Cli::try_parse_from([
            "speedia-cli",
            "plan",
            "model.gguf",
            "--ctx",
            "8192",
            "--kv-type",
            "q8-0",
            "--json",
        ])
        .expect("parse plan");
        assert!(matches!(
            plan.command,
            Command::Plan {
                ctx: Some(8192),
                kv_type: CliKvType::Q8_0,
                json: true,
                ..
            }
        ));

        let bench =
            Cli::try_parse_from(["speedia-cli", "bench", "model.gguf"]).expect("parse bench");
        assert!(matches!(bench.command, Command::Bench { .. }));

        let run = Cli::try_parse_from(["speedia-cli", "run", "model.gguf"]).expect("parse run");
        assert!(matches!(run.command, Command::Run { .. }));
    }
}
