use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use clap::{Args, Parser, Subcommand, ValueEnum};
use serde::Serialize;
use speedia_core::engine_config::{
    EngineConfig, FlashAttnMode, SupportedFlags, format_command_line,
};
use speedia_core::gguf::{ModelInfo, read_model_info};
use speedia_core::hardware::{Detected, GpuKind, HardwareFingerprint, PowerState};
use speedia_core::heuristics::{HeuristicResult, suggest_config};
use speedia_core::models::{
    ModelArchitectureKind, ModelPerformance, ModelScanCacheStore, ModelScanOptions,
    MultipartStatus, scan_model_folders,
};
use speedia_core::planner::{
    FitStatus, KvCacheType, KvValidationComparison, MemoryPlan, PlanRequest, compare_kv_estimate,
    parse_llama_kv_cache_log, plan_memory,
};
use speedia_core::profile::{Profile, ProfileStore, ResolvedProfile, builtin_goal_for_id};
use speedia_core::restore::{ProcessPriority, SystemTuningOptions};
use speedia_core::tuner::{
    BenchCacheStore, DEFAULT_TIME_BUDGET_SECS, MAX_TIME_BUDGET_SECS, MIN_TIME_BUDGET_SECS,
    TunerOptions, TunerOutcome, TunerReport, TunerStep,
};
use speedia_core::{APP_NAME, APP_VERSION, OptimizationGoal};
use speedia_engine::{
    ApprovedEngineBinary, AutoRestartConfig, BenchCacheIdentity, BuiltinProfileResolution,
    BuiltinProfileResolutionRequest, BuiltinProfileSource, DEFAULT_HOST, DEFAULT_OLLAMA_PORT,
    DEFAULT_PORT, EngineBackend, EngineManager, EngineProbeResult, EngineStatus, LifecycleOptions,
    OllamaModelInfo, PartialCacheNotice, SpeediaPaths, TargetArch, TargetOs, TelemetrySampler,
    accept_installed_engine, build_ollama_env, discover_engines, discover_llama_binary_for_paths,
    discover_local_ollama_models, discover_ollama_binary, download_and_install_asset,
    fetch_llama_release_catalog, fetch_ollama_models, load_settings_or_quarantine, ollama_exe_name,
    probe_engine_devices_approved, probe_fit_capability_approved, probe_llama_server_for_paths,
    probe_ollama_binary, resolve_active_server_binary, resolve_bench_cache_identity,
    resolve_builtin_profiles_with_cache, run_autotune_with_engine, select_asset_for_backend,
    validate_ollama_model_name,
};
use speedia_platform::{
    InstanceLock, RecoveryReport, SystemGuard, current_platform, detect_hardware,
};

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

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliFlashAttn {
    Auto,
    On,
    Off,
}

impl From<CliFlashAttn> for FlashAttnMode {
    fn from(value: CliFlashAttn) -> Self {
        match value {
            CliFlashAttn::Auto => Self::Auto,
            CliFlashAttn::On => Self::On,
            CliFlashAttn::Off => Self::Off,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliBackend {
    Cpu,
    Vulkan,
    Cuda,
    Rocm,
    Sycl,
    Opencl,
    Openvino,
    Metal,
}

impl From<CliBackend> for EngineBackend {
    fn from(value: CliBackend) -> Self {
        match value {
            CliBackend::Cpu => Self::Cpu,
            CliBackend::Vulkan => Self::Vulkan,
            CliBackend::Cuda => Self::Cuda,
            CliBackend::Rocm => Self::Rocm,
            CliBackend::Sycl => Self::Sycl,
            CliBackend::Opencl => Self::OpenCl,
            CliBackend::Openvino => Self::OpenVino,
            CliBackend::Metal => Self::Metal,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum CliPriority {
    Normal,
    AboveNormal,
    High,
}

impl From<CliPriority> for ProcessPriority {
    fn from(value: CliPriority) -> Self {
        match value {
            CliPriority::Normal => Self::Normal,
            CliPriority::AboveNormal => Self::AboveNormal,
            CliPriority::High => Self::High,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum CliGoal {
    Fast,
    LongContext,
    Lightweight,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum CliEngineKind {
    LlamaCpp,
    Ollama,
}

impl From<CliGoal> for OptimizationGoal {
    fn from(value: CliGoal) -> Self {
        match value {
            CliGoal::Fast => Self::Fast,
            CliGoal::LongContext => Self::LongContext,
            CliGoal::Lightweight => Self::Lightweight,
        }
    }
}

#[derive(Debug, Args)]
struct BenchArgs {
    /// Path to the local GGUF model file.
    model: PathBuf,
    /// Target optimization goal.
    #[arg(long, value_enum, default_value = "fast")]
    goal: CliGoal,
    /// Optional path to llama-bench binary, llama-server binary, or directory.
    #[arg(long)]
    bench_bin: Option<PathBuf>,
    /// Maximum optimization time budget in seconds (defaults to adaptive 600-1800s).
    #[arg(long)]
    budget_secs: Option<u64>,
    /// Allow testing q8_0 KV cache even when f16 already fits (may slightly reduce quality).
    #[arg(long)]
    allow_kv_quality_loss: bool,
    /// Ignore cached benchmark results and re-run all trials.
    #[arg(long)]
    no_cache: bool,
    /// Resume an interrupted optimization checkpoint when compatible.
    #[arg(long)]
    resume: bool,
    /// Use longer prompt/generation runs to expose thermal throttling.
    #[arg(long)]
    extended_thermal: bool,
    /// Override repetitions per trial after warmup.
    #[arg(long)]
    repetitions: Option<u32>,
    /// Override prompt tokens per run (-p).
    #[arg(long)]
    n_prompt: Option<u32>,
    /// Override generation tokens per run (-n).
    #[arg(long)]
    n_gen: Option<u32>,
    /// Output machine-readable JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Subcommand)]
enum ProfileCommand {
    /// List built-in heuristic presets and saved custom profiles.
    List {
        /// Optional GGUF model to evaluate heuristic parameters against.
        #[arg(long)]
        model: Option<PathBuf>,
        /// Optional path to llama-server binary or directory for flag adaptation.
        #[arg(long)]
        engine_bin: Option<PathBuf>,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Suggest initial heuristic settings (Section 6.6) for a model and goal.
    Suggest {
        /// Path to the local GGUF model file.
        model: PathBuf,
        /// Optimization goal.
        #[arg(long, value_enum, default_value = "fast")]
        goal: CliGoal,
        /// Optional path to llama-server binary or directory.
        #[arg(long)]
        engine_bin: Option<PathBuf>,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Set the active profile ID in profiles.json (e.g., builtin:fast, fast, or custom:my-preset).
    Use {
        /// Profile ID or built-in shorthand (fast, long_context, lightweight).
        id: String,
    },
    /// Export a profile to a shareable JSON file (stripping local model paths).
    Export {
        /// Profile ID or built-in shorthand.
        id: String,
        /// Destination JSON file path.
        output: PathBuf,
        /// Optional GGUF model when exporting a built-in heuristic profile.
        #[arg(long)]
        model: Option<PathBuf>,
        /// Optional path to llama-server binary or directory.
        #[arg(long)]
        engine_bin: Option<PathBuf>,
    },
    /// Import and validate a profile JSON file into profiles.json.
    Import {
        /// Source profile JSON file path.
        input: PathBuf,
    },
}

#[derive(Debug, Subcommand)]
enum SystemCommand {
    /// Inspect active power plan, high-performance plan availability, and restore.json journal.
    Status {
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Run Section 6.4 startup recovery on any orphaned entries in restore.json.
    Recover {
        /// Simulate recovery without changing OS settings or deleting restore.json.
        #[arg(long)]
        dry_run: bool,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum EngineCommand {
    /// List discovered and managed llama.cpp server binaries.
    List {
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Query live GitHub releases of ggml-org/llama.cpp compatible with this host.
    Releases {
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Download, verify (HTTPS, size, SHA-256), and extract a llama.cpp release (unaccepted until `engine accept`).
    Download {
        /// Compute backend to download.
        #[arg(long, value_enum, default_value = "cpu")]
        backend: CliBackend,
    },
    /// Mark a previously downloaded managed engine ID as accepted for execution.
    Accept {
        /// Managed engine ID (e.g., managed:b13090-vulkan).
        id: String,
    },
    /// Probe version, supported flags (--help), and devices of an engine binary.
    Probe {
        /// Engine backend to probe (llama-cpp or ollama).
        #[arg(long, value_enum, default_value = "llama-cpp")]
        engine: CliEngineKind,
        /// Optional path to llama-server or ollama binary (or containing directory).
        #[arg(long)]
        engine_bin: Option<PathBuf>,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Args)]
struct RunArgs {
    /// Local GGUF model path (required for llama-cpp) or Ollama model name/tag (optional for ollama).
    model: Option<PathBuf>,
    /// Inference engine backend to launch (llama-cpp or ollama).
    #[arg(long, value_enum, default_value = "llama-cpp")]
    engine: CliEngineKind,
    /// Path to llama-server or ollama binary (or containing directory).
    #[arg(long)]
    engine_bin: Option<PathBuf>,
    /// Optional profile ID or built-in shorthand (fast, long_context, lightweight).
    #[arg(long)]
    profile: Option<String>,
    /// Loopback host to bind (only 127.0.0.1 is allowed).
    #[arg(long)]
    host: Option<String>,
    /// Loopback TCP port.
    #[arg(long)]
    port: Option<u16>,
    /// Context size in tokens (-c).
    #[arg(long)]
    ctx: Option<u32>,
    /// Number of generation threads (-t).
    #[arg(long)]
    threads: Option<u32>,
    /// Number of GPU layers (-ngl).
    #[arg(long)]
    ngl: Option<u32>,
    /// Logical batch size (-b).
    #[arg(long)]
    batch: Option<u32>,
    /// Physical micro-batch size (-ub).
    #[arg(long)]
    ubatch: Option<u32>,
    /// Flash Attention mode (-fa).
    #[arg(long, value_enum)]
    flash_attn: Option<CliFlashAttn>,
    /// KV cache type for both K and V (--cache-type-k / --cache-type-v).
    #[arg(long, value_enum)]
    kv_type: Option<CliKvType>,
    /// Disable mmap (--no-mmap).
    #[arg(long)]
    no_mmap: bool,
    /// Lock model in RAM (--mlock).
    #[arg(long)]
    mlock: bool,
    /// Keep MoE experts on CPU (--cpu-moe).
    #[arg(long)]
    cpu_moe: bool,
    /// Number of MoE layers kept on CPU (--n-cpu-moe).
    #[arg(long)]
    n_cpu_moe: Option<u32>,
    /// Unload the model after N seconds of inactivity.
    #[arg(long)]
    idle_timeout: Option<u64>,
    /// Automatically restart llama-server on unexpected exit.
    #[arg(long)]
    auto_restart: bool,
    /// Maximum automatic restart attempts.
    #[arg(long, default_value_t = 2)]
    max_restarts: u32,
    /// Print the generated command and simulate system changes without starting llama-server.
    #[arg(long)]
    dry_run: bool,
    /// Do not switch the Windows power plan while the engine runs.
    #[arg(long)]
    no_power_plan: bool,
    /// Allow switching to High Performance power plan while running on battery (disabled by default).
    #[arg(long)]
    allow_power_plan_on_battery: bool,
    /// Scheduling priority applied to the running llama-server process (never realtime).
    #[arg(long, value_enum, default_value = "above-normal")]
    priority: CliPriority,
    /// Launch llama-server while simulating OS power-plan and priority changes in dry-run mode.
    #[arg(long)]
    system_dry_run: bool,
}

#[derive(Debug, Subcommand)]
enum ModelsCommand {
    /// Scan configured (or explicitly passed) local folders for GGUF models under D14 limits.
    Scan {
        /// Optional folders to scan instead of configured model_folders in engine.json.
        dirs: Vec<PathBuf>,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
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
    /// Discover, download, verify, and probe llama.cpp binaries.
    Engine {
        #[command(subcommand)]
        action: EngineCommand,
    },
    /// Run Section 6.5 coordinate-descent autotuning with llama-bench.
    Bench(BenchArgs),
    /// Launch llama-server with a model on loopback and manage its lifecycle.
    Run(RunArgs),
    /// Inspect or recover reversible OS integration state (power plans and restore.json).
    System {
        #[command(subcommand)]
        action: SystemCommand,
    },
    /// Manage heuristic presets and JSON profiles.
    Profile {
        #[command(subcommand)]
        action: ProfileCommand,
    },
    /// Scan local GGUF model folders and show fit + measured/estimated throughput.
    Models {
        #[command(subcommand)]
        action: ModelsCommand,
    },
    /// Sample local CPU, RAM, GPU, and temperature telemetry once.
    Telemetry {
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Print the parameter catalog (as Markdown glossary or JSON).
    Catalog {
        /// Render the bilingual Markdown parameter glossary (used to generate docs/PARAMETERS.md).
        #[arg(long)]
        markdown: bool,
        /// Output raw JSON from param_catalog.json.
        #[arg(long)]
        json: bool,
    },
    /// Export the shared privacy-preserving `speedia-hw-profile` v1 JSON (for SpeedIA Web & Router).
    HwProfile {
        /// Persist the profile to `<config_dir>/hw_profile.json`.
        #[arg(long)]
        write: bool,
    },
}

#[derive(Debug, Serialize)]
struct PlanJsonOutput {
    hardware: HardwareFingerprint,
    model: ModelInfo,
    plan: MemoryPlan,
    kv_validation: Option<KvValidationComparison>,
}

fn resolve_cli_paths() -> Result<SpeediaPaths, ExitCode> {
    let paths = SpeediaPaths::resolve().map_err(|err| {
        eprintln!("Error resolving SpeedIA data directory: {err}");
        ExitCode::FAILURE
    })?;
    match paths.ensure_dirs_with_warnings() {
        Ok(warnings) => {
            for warning in warnings {
                eprintln!("Warning: {warning}");
            }
            Ok(paths)
        }
        Err(err) => {
            eprintln!("Error preparing SpeedIA data directory: {err}");
            Err(ExitCode::FAILURE)
        }
    }
}

fn gather_hardware_for_paths(
    paths: &SpeediaPaths,
    engine_bin: Option<&Path>,
) -> HardwareFingerprint {
    let platform = current_platform();
    let discovered = if let Some(explicit) = engine_bin {
        discover_llama_binary_for_paths(paths, Some(explicit)).or_else(|| {
            resolve_active_server_binary(paths, Some(explicit))
                .ok()
                .and_then(|bin| ApprovedEngineBinary::verify(paths, &bin).ok())
        })
    } else {
        resolve_active_server_binary(paths, None)
            .ok()
            .and_then(|bin| ApprovedEngineBinary::verify(paths, &bin).ok())
            .or_else(|| discover_llama_binary_for_paths(paths, None))
    };
    let engine_devices =
        discovered
            .as_ref()
            .and_then(|bin| match probe_engine_devices_approved(bin) {
                Ok(devices) => Some(devices),
                Err(err) => {
                    eprintln!(
                        "Note: engine device probe failed for '{}': {err}",
                        bin.as_path().display()
                    );
                    None
                }
            });

    if let Some(explicit) = engine_bin
        && discovered.is_none()
    {
        eprintln!(
            "Note: specified engine binary '{}' was not found or is not accepted for execution; falling back to OS GPU detection.",
            explicit.display()
        );
    }

    detect_hardware(platform.as_ref(), engine_devices.as_deref())
}

fn gather_hardware(engine_bin: Option<&Path>) -> HardwareFingerprint {
    match SpeediaPaths::resolve() {
        Ok(paths) => gather_hardware_for_paths(&paths, engine_bin),
        Err(_) => detect_hardware(current_platform().as_ref(), None),
    }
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
            if let Ok(paths) = resolve_cli_paths() {
                let _ = speedia_engine::save_hw_profile(&paths, &hardware);
            }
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
                if let Ok(paths) = SpeediaPaths::resolve()
                    && let Some(bin) =
                        discover_llama_binary_for_paths(&paths, engine_bin.as_deref())
                {
                    let fit = probe_fit_capability_approved(&bin);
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
                const MAX_COMPARE_LOG_BYTES: u64 = 8 * 1024 * 1024;
                match speedia_core::read_bounded_utf8_file(&log_path, MAX_COMPARE_LOG_BYTES) {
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
        Command::Engine { action } => handle_engine_command(action),
        Command::Bench(args) => handle_bench_command(args),
        Command::Run(args) => handle_run_command(args),
        Command::System { action } => handle_system_command(action),
        Command::Profile { action } => handle_profile_command(action),
        Command::Models { action } => handle_models_command(action),
        Command::Telemetry { json } => handle_telemetry_command(json),
        Command::Catalog { markdown, json } => handle_catalog_command(markdown, json),
        Command::HwProfile { write } => handle_hw_profile_command(write),
    }
}

fn handle_hw_profile_command(write: bool) -> ExitCode {
    let hardware = gather_hardware(None);
    let profile = match speedia_core::hw_profile::HwProfileV1::from_hardware(&hardware) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("Failed to build speedia-hw-profile v1: {err}");
            return ExitCode::FAILURE;
        }
    };
    let json = match profile.to_json_pretty() {
        Ok(s) => s,
        Err(err) => {
            eprintln!("Failed to serialize speedia-hw-profile v1: {err}");
            return ExitCode::FAILURE;
        }
    };
    if write {
        match resolve_cli_paths() {
            Ok(paths) => {
                if let Err(err) = speedia_engine::save_hw_profile(&paths, &hardware) {
                    eprintln!("Failed to write hw_profile.json: {err}");
                    return ExitCode::FAILURE;
                }
            }
            Err(code) => return code,
        }
    }
    println!("{json}");
    ExitCode::SUCCESS
}

fn handle_catalog_command(markdown: bool, json: bool) -> ExitCode {
    let catalog = speedia_core::catalog::ParamCatalog::default_catalog();
    if json {
        match serde_json::to_string_pretty(catalog) {
            Ok(out) => {
                println!("{out}");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("Failed to serialize parameter catalog: {err}");
                ExitCode::FAILURE
            }
        }
    } else if markdown {
        print!("{}", catalog.render_markdown_glossary());
        ExitCode::SUCCESS
    } else {
        println!(
            "SpeedIA Parameter Catalog ({}) — {} parameters:",
            catalog.schema,
            catalog.parameters.len()
        );
        for p in &catalog.parameters {
            println!("  {:18} {:16} {}", p.id, p.flag, p.label.en);
        }
        ExitCode::SUCCESS
    }
}

fn handle_models_command(action: ModelsCommand) -> ExitCode {
    match action {
        ModelsCommand::Scan { dirs, json } => {
            let paths = match resolve_cli_paths() {
                Ok(p) => p,
                Err(code) => return code,
            };
            let (settings, settings_warn) = load_settings_or_quarantine(&paths);
            if let Some(warn) = settings_warn {
                eprintln!("Warning: {warn}");
            }
            let folders = if dirs.is_empty() {
                settings.model_folders
            } else {
                dirs
            };
            let hardware = gather_hardware_for_paths(&paths, None);
            let server_bin = resolve_active_server_binary(&paths, None).ok();
            let server_probe = server_bin
                .as_deref()
                .and_then(|b| probe_llama_server_for_paths(&paths, b).ok());
            let cache_identity =
                resolve_bench_cache_identity(&paths, server_bin.as_deref(), server_probe.as_ref());
            let (bench_cache, bench_warn) =
                BenchCacheStore::load_or_quarantine(&paths.bench_cache_path());
            if let Some(warn) = bench_warn {
                eprintln!("Warning: {warn}");
            }
            let (mut scan_cache, scan_warn) =
                ModelScanCacheStore::load_or_quarantine(&paths.model_scan_cache_path());
            if let Some(warn) = &scan_warn {
                eprintln!("Warning: {warn}");
            }
            let cancel = AtomicBool::new(false);
            let options = ModelScanOptions {
                engine_version: cache_identity.engine_version,
                engine_backends: cache_identity.engine_backends,
                ..ModelScanOptions::default()
            };
            let result = scan_model_folders(
                &folders,
                &hardware,
                &bench_cache,
                &mut scan_cache,
                &options,
                &cancel,
            );
            if !result.cancelled
                && let Err(err) = scan_cache.save_to_path(&paths.model_scan_cache_path())
                && (!matches!(err, speedia_core::CoreError::NewerSchema { .. })
                    || scan_warn.is_none())
            {
                eprintln!("Warning: could not persist model_scan_cache.json: {err}");
            }
            if json {
                match serde_json::to_string_pretty(&result) {
                    Ok(s) => println!("{s}"),
                    Err(err) => {
                        eprintln!("Failed to serialize model scan result: {err}");
                        return ExitCode::FAILURE;
                    }
                }
            } else {
                println!(
                    "Scanned {} file(s) across {} folder(s) -> {} model(s)",
                    result.scanned_files,
                    result.folders.len(),
                    result.models.len()
                );
                for err in &result.folder_errors {
                    eprintln!("Folder error [{}]: {}", err.folder, err.message);
                }
                for m in &result.models {
                    let kind = match m.architecture_kind {
                        ModelArchitectureKind::Dense => "dense".to_owned(),
                        ModelArchitectureKind::Moe {
                            expert_count,
                            expert_used_count,
                        } => match expert_used_count {
                            Some(u) => format!("MoE {u}/{expert_count}"),
                            None => format!("MoE ?/{expert_count}"),
                        },
                    };
                    let perf = match &m.performance {
                        ModelPerformance::Measured {
                            tg_tokens_per_sec, ..
                        } => format!("{tg_tokens_per_sec:.1} tok/s [measured]"),
                        ModelPerformance::MeasuredOtherPowerState {
                            tg_tokens_per_sec,
                            power_state,
                            ..
                        } => match power_state.as_str() {
                            "battery" => {
                                format!("{tg_tokens_per_sec:.1} tok/s [measured on battery]")
                            }
                            "ac" => {
                                format!("{tg_tokens_per_sec:.1} tok/s [measured on AC power]")
                            }
                            other => {
                                format!("{tg_tokens_per_sec:.1} tok/s [measured: {other}]")
                            }
                        },
                        ModelPerformance::Partial {
                            tg_tokens_per_sec,
                            steps_done,
                            steps_total,
                            ..
                        } => format!(
                            "{tg_tokens_per_sec:.1} tok/s [partial {steps_done}/{steps_total}]"
                        ),
                        ModelPerformance::Estimated {
                            tg_tokens_per_sec, ..
                        } => format!("~{tg_tokens_per_sec:.1} tok/s [estimated]"),
                        ModelPerformance::Unavailable { reason, .. } => {
                            format!("unavailable ({reason})")
                        }
                    };
                    let split_tag = match m.multipart {
                        MultipartStatus::SingleFile => String::new(),
                        MultipartStatus::Complete { shards } => format!(" | {shards} shards"),
                        MultipartStatus::Incomplete {
                            found, expected, ..
                        } => format!(" | incomplete {found}/{expected}"),
                    };
                    let params = m.parameter_label.as_deref().unwrap_or("-");
                    println!(
                        "  - {} ({}, {}, {}, {}, ctx {}){} | fit={:?} | {}",
                        m.name,
                        fmt_bytes(m.total_size_bytes),
                        m.quantization_label,
                        params,
                        kind,
                        m.max_context_tokens,
                        split_tag,
                        m.fit_status,
                        perf
                    );
                }
            }
            ExitCode::SUCCESS
        }
    }
}

fn format_telemetry_sample_text(sample: &speedia_engine::TelemetrySample) -> String {
    let cpu = match &sample.system_cpu_percent {
        Detected::Known { value } => format!("{value:.1}%"),
        Detected::Unknown { reason } => format!("unavailable ({reason})"),
    };
    let ram = match (
        &sample.system_ram_used_bytes,
        &sample.system_ram_total_bytes,
    ) {
        (Detected::Known { value: used }, Detected::Known { value: total }) => {
            format!("{} / {}", fmt_bytes(*used), fmt_bytes(*total))
        }
        _ => "unavailable".to_owned(),
    };
    let gpu_util = match &sample.hardware.gpu_utilization_percent {
        Detected::Known { value } => format!("{value:.1}%"),
        Detected::Unknown { reason } => format!("unavailable ({reason})"),
    };
    let gpu_vram = match (
        &sample.hardware.gpu_vram_used_bytes,
        &sample.hardware.gpu_vram_total_bytes,
    ) {
        (Detected::Known { value: used }, Detected::Known { value: total }) => {
            format!("{} / {}", fmt_bytes(*used), fmt_bytes(*total))
        }
        (Detected::Known { value: used }, Detected::Unknown { .. }) => fmt_bytes(*used),
        (Detected::Unknown { reason }, _) => format!("unavailable ({reason})"),
    };
    let gpu_temp = match &sample.hardware.gpu_temperature_celsius {
        Detected::Known { value } => format!("{value:.1} C"),
        Detected::Unknown { reason } => format!("unavailable ({reason})"),
    };
    let sys_temp = match &sample.hardware.system_temperature_celsius {
        Detected::Known { value } => format!("{value:.1} C"),
        Detected::Unknown { reason } => format!("unavailable ({reason})"),
    };
    let mut out = format!(
        "CPU: {cpu}\nRAM: {ram}\nGPU ({}): util={gpu_util} | VRAM={gpu_vram} | source={}\nGPU Temp: {gpu_temp}\nSystem thermal zone temperature: {sys_temp} (source={})\n",
        sample.hardware.gpu_name.as_deref().unwrap_or("unknown"),
        sample.hardware.gpu_source.as_deref().unwrap_or("none"),
        sample
            .hardware
            .temperature_source
            .as_deref()
            .unwrap_or("none")
    );
    if matches!(
        sample.hardware.system_temperature_celsius,
        Detected::Known { .. }
    ) {
        out.push_str(
            "  Note: ACPI system thermal zone sensor (not a dedicated CPU or GPU sensor).\n",
        );
    }
    out
}

fn handle_telemetry_command(json: bool) -> ExitCode {
    let paths = match resolve_cli_paths() {
        Ok(p) => p,
        Err(code) => return code,
    };
    let platform: Arc<dyn speedia_platform::Platform> = Arc::from(current_platform());
    let guard = Arc::new(SystemGuard::new(
        paths.restore_journal_path(),
        Arc::clone(&platform),
        true,
    ));
    let manager = Arc::new(EngineManager::with_system_guard(paths, guard));
    let sampler = TelemetrySampler::new(manager, platform);
    let sample = sampler.sample_once_now();
    sampler.shutdown();

    if json {
        match serde_json::to_string_pretty(&sample) {
            Ok(s) => println!("{s}"),
            Err(err) => {
                eprintln!("Failed to serialize telemetry sample: {err}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        print!("{}", format_telemetry_sample_text(&sample));
    }
    ExitCode::SUCCESS
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum CliProfileSource {
    Cache,
    Heuristic,
    Custom,
}

impl CliProfileSource {
    fn as_label(self) -> &'static str {
        match self {
            Self::Cache => "cache",
            Self::Heuristic => "heuristic",
            Self::Custom => "custom",
        }
    }
}

impl From<BuiltinProfileSource> for CliProfileSource {
    fn from(source: BuiltinProfileSource) -> Self {
        match source {
            BuiltinProfileSource::Cache => Self::Cache,
            BuiltinProfileSource::Heuristic => Self::Heuristic,
        }
    }
}

#[derive(Debug, Serialize)]
struct CliResolvedProfileEntry {
    #[serde(flatten)]
    resolved: ResolvedProfile,
    source: CliProfileSource,
}

#[derive(Debug, Serialize)]
struct ProfileListJsonOutput {
    active_profile_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    partial_cache: Option<PartialCacheNotice>,
    profiles: Vec<CliResolvedProfileEntry>,
}

struct CliEngineProbeContext {
    server_probe: Option<EngineProbeResult>,
    cache_identity: BenchCacheIdentity,
}

struct CliProfileResolutionContext<'a> {
    paths: &'a SpeediaPaths,
    hardware: &'a HardwareFingerprint,
    model: Option<&'a ModelInfo>,
    server_probe: Option<&'a EngineProbeResult>,
    cache_identity: &'a BenchCacheIdentity,
    host: &'a str,
    port: u16,
}

struct ResolvedCliProfile {
    profile: Profile,
    source: CliProfileSource,
    partial_cache: Option<PartialCacheNotice>,
}

fn resolve_cli_engine_probe_context(
    paths: &SpeediaPaths,
    engine_bin: Option<&Path>,
) -> CliEngineProbeContext {
    let resolved_server = resolve_active_server_binary(paths, engine_bin).ok();
    let server_probe = resolved_server
        .as_deref()
        .and_then(|bin| probe_llama_server_for_paths(paths, bin).ok());
    let cache_identity = resolve_bench_cache_identity(
        paths,
        resolved_server.as_deref().or(engine_bin),
        server_probe.as_ref(),
    );
    CliEngineProbeContext {
        server_probe,
        cache_identity,
    }
}

fn resolve_supported_flags(
    paths: &SpeediaPaths,
    engine_bin: Option<&Path>,
) -> Option<SupportedFlags> {
    let bin = resolve_active_server_binary(paths, engine_bin).ok()?;
    probe_llama_server_for_paths(paths, &bin)
        .ok()
        .map(|r| r.supported_flags)
}

fn resolve_cli_builtin_profiles(ctx: &CliProfileResolutionContext<'_>) -> BuiltinProfileResolution {
    let resolution = resolve_builtin_profiles_with_cache(&BuiltinProfileResolutionRequest {
        paths: ctx.paths,
        hardware: ctx.hardware,
        model: ctx.model,
        supported_flags: ctx.server_probe.map(|p| &p.supported_flags),
        cache_identity: ctx.cache_identity,
        host: ctx.host,
        port: ctx.port,
        allow_kv_quality_loss: false,
        bench_io_lock: None,
    });
    if let Some(msg) = &resolution.cache_warning {
        eprintln!("Warning: {msg}");
    }
    resolution
}

fn resolve_profile_by_id(
    store: &ProfileStore,
    id_or_shorthand: &str,
    ctx: &CliProfileResolutionContext<'_>,
) -> Result<ResolvedCliProfile, String> {
    if let Some(goal) = builtin_goal_for_id(id_or_shorthand) {
        let builtins = resolve_cli_builtin_profiles(ctx);
        let source = CliProfileSource::from(builtins.source_for_goal(goal));
        let partial_cache = if source == CliProfileSource::Cache {
            builtins.partial_cache.clone()
        } else {
            None
        };
        return builtins
            .profiles
            .into_iter()
            .find(|r| r.profile.goal == goal)
            .map(|r| ResolvedCliProfile {
                profile: r.profile,
                source,
                partial_cache,
            })
            .ok_or_else(|| "built-in profile not found".to_owned());
    }
    store
        .custom_profiles
        .iter()
        .find(|p| p.id == id_or_shorthand)
        .cloned()
        .map(|profile| ResolvedCliProfile {
            profile,
            source: CliProfileSource::Custom,
            partial_cache: None,
        })
        .ok_or_else(|| format!("profile '{id_or_shorthand}' not found"))
}

fn load_cli_settings(paths: &SpeediaPaths) -> speedia_engine::EngineSettings {
    let (settings, warning) = load_settings_or_quarantine(paths);
    if let Some(msg) = warning {
        eprintln!("Warning: {msg}");
    }
    settings
}

fn load_cli_profiles(paths: &SpeediaPaths) -> ProfileStore {
    let (store, warning) = ProfileStore::load_or_quarantine(&paths.profiles_path());
    if let Some((_, msg)) = warning {
        eprintln!("Warning: {msg}");
    }
    store
}

fn handle_profile_command(action: ProfileCommand) -> ExitCode {
    let Ok(paths) = resolve_cli_paths() else {
        return ExitCode::FAILURE;
    };
    match action {
        ProfileCommand::List {
            model,
            engine_bin,
            json,
        } => {
            let store = load_cli_profiles(&paths);
            let settings = load_cli_settings(&paths);
            let model_info = match model.as_deref() {
                Some(path) => match read_model_info(path) {
                    Ok(m) => Some(m),
                    Err(err) => {
                        eprintln!("Error reading model '{}': {err}", path.display());
                        return ExitCode::FAILURE;
                    }
                },
                None => None,
            };
            let hardware = gather_hardware_for_paths(&paths, engine_bin.as_deref());
            let probe_ctx = resolve_cli_engine_probe_context(&paths, engine_bin.as_deref());
            let resolution_ctx = CliProfileResolutionContext {
                paths: &paths,
                hardware: &hardware,
                model: model_info.as_ref(),
                server_probe: probe_ctx.server_probe.as_ref(),
                cache_identity: &probe_ctx.cache_identity,
                host: &settings.host,
                port: settings.port,
            };
            let builtin_resolution = resolve_cli_builtin_profiles(&resolution_ctx);
            let partial_cache = builtin_resolution.partial_cache.clone();
            let has_cached_builtins = !builtin_resolution.hydrated_goals.is_empty();
            let mut profiles: Vec<CliResolvedProfileEntry> = builtin_resolution
                .into_profiles_with_source()
                .into_iter()
                .map(|(resolved, source)| CliResolvedProfileEntry {
                    resolved,
                    source: source.into(),
                })
                .collect();
            for custom in &store.custom_profiles {
                profiles.push(CliResolvedProfileEntry {
                    resolved: ResolvedProfile {
                        profile: custom.clone(),
                        plan: None,
                        notes: Vec::new(),
                    },
                    source: CliProfileSource::Custom,
                });
            }
            let active_profile_id = store.resolve_active_profile_id();
            if json {
                let output = ProfileListJsonOutput {
                    active_profile_id,
                    partial_cache,
                    profiles,
                };
                match serde_json::to_string_pretty(&output) {
                    Ok(out) => println!("{out}"),
                    Err(err) => {
                        eprintln!("Failed to serialize profiles: {err}");
                        return ExitCode::FAILURE;
                    }
                }
            } else {
                print!(
                    "{}",
                    format_profile_list_text(
                        &active_profile_id,
                        &profiles,
                        model_info.is_some(),
                        has_cached_builtins,
                        partial_cache.as_ref(),
                    )
                );
            }
            ExitCode::SUCCESS
        }
        ProfileCommand::Suggest {
            model,
            goal,
            engine_bin,
            json,
        } => {
            let model_info = match read_model_info(&model) {
                Ok(m) => m,
                Err(err) => {
                    eprintln!("Error reading model '{}': {err}", model.display());
                    return ExitCode::FAILURE;
                }
            };
            let settings = load_cli_settings(&paths);
            let hardware = gather_hardware_for_paths(&paths, engine_bin.as_deref());
            let supported = resolve_supported_flags(&paths, engine_bin.as_deref());
            let result: HeuristicResult = suggest_config(
                &hardware,
                Some(&model_info),
                goal.into(),
                supported.as_ref(),
                &settings.host,
                settings.port,
            );
            if json {
                match serde_json::to_string_pretty(&result) {
                    Ok(out) => println!("{out}"),
                    Err(err) => {
                        eprintln!("Failed to serialize suggestion: {err}");
                        return ExitCode::FAILURE;
                    }
                }
            } else {
                print!("{}", format_profile_suggest_text(&result));
            }
            ExitCode::SUCCESS
        }
        ProfileCommand::Use { id } => {
            let mut store = load_cli_profiles(&paths);
            let canonical = if let Some(goal) = builtin_goal_for_id(&id) {
                speedia_core::profile::builtin_id_for_goal(goal).to_owned()
            } else if store.custom_profiles.iter().any(|p| p.id == id) {
                id
            } else {
                eprintln!("Profile '{id}' was not found.");
                return ExitCode::FAILURE;
            };
            store.active_profile_id = canonical.clone();
            if let Err(err) = store.save_to_path(&paths.profiles_path()) {
                eprintln!("Failed to save active profile: {err}");
                return ExitCode::FAILURE;
            }
            println!("Active profile set to '{canonical}'.");
            ExitCode::SUCCESS
        }
        ProfileCommand::Export {
            id,
            output,
            model,
            engine_bin,
        } => {
            let store = load_cli_profiles(&paths);
            let settings = load_cli_settings(&paths);
            let model_info = match model.as_deref() {
                Some(path) => match read_model_info(path) {
                    Ok(m) => Some(m),
                    Err(err) => {
                        eprintln!("Error reading model '{}': {err}", path.display());
                        return ExitCode::FAILURE;
                    }
                },
                None => None,
            };
            let hardware = gather_hardware_for_paths(&paths, engine_bin.as_deref());
            let probe_ctx = resolve_cli_engine_probe_context(&paths, engine_bin.as_deref());
            let resolution_ctx = CliProfileResolutionContext {
                paths: &paths,
                hardware: &hardware,
                model: model_info.as_ref(),
                server_probe: probe_ctx.server_probe.as_ref(),
                cache_identity: &probe_ctx.cache_identity,
                host: &settings.host,
                port: settings.port,
            };
            let profile = match resolve_profile_by_id(&store, &id, &resolution_ctx) {
                Ok(resolved) => resolved.profile,
                Err(err) => {
                    eprintln!("Export failed: {err}");
                    return ExitCode::FAILURE;
                }
            };
            if let Err(err) = profile.export_to_path(&output) {
                eprintln!("Failed to write '{}': {err}", output.display());
                return ExitCode::FAILURE;
            }
            println!(
                "Exported profile '{}' to '{}'.",
                profile.id,
                output.display()
            );
            ExitCode::SUCCESS
        }
        ProfileCommand::Import { input } => {
            let profile = match Profile::import_from_path(&input) {
                Ok(p) => p,
                Err(err) => {
                    eprintln!("Invalid profile file '{}': {err}", input.display());
                    return ExitCode::FAILURE;
                }
            };
            let mut store = load_cli_profiles(&paths);
            let assigned_id = match store.import_profile(profile) {
                Ok(id) => id,
                Err(err) => {
                    eprintln!("Import failed: {err}");
                    return ExitCode::FAILURE;
                }
            };
            if let Err(err) = store.save_to_path(&paths.profiles_path()) {
                eprintln!("Failed to save profiles: {err}");
                return ExitCode::FAILURE;
            }
            println!("Imported profile as '{assigned_id}'.");
            ExitCode::SUCCESS
        }
    }
}

fn handle_system_command(action: SystemCommand) -> ExitCode {
    let Ok(paths) = resolve_cli_paths() else {
        return ExitCode::FAILURE;
    };
    let platform: Arc<dyn speedia_platform::Platform> = Arc::from(current_platform());

    match action {
        SystemCommand::Status { json } => {
            let guard = SystemGuard::new(paths.restore_journal_path(), platform, false);
            let snap = guard.snapshot();
            if json {
                match serde_json::to_string_pretty(&snap) {
                    Ok(out) => println!("{out}"),
                    Err(err) => {
                        eprintln!("Failed to serialize system safety status: {err}");
                        return ExitCode::FAILURE;
                    }
                }
            } else {
                println!(
                    "Platform: {} (supported: {}, tray: {})",
                    snap.platform_name, snap.platform_supported, snap.supports_tray
                );
                match &snap.active_power_plan {
                    Some(plan) => println!("Active power plan: {} ({})", plan.name, plan.id),
                    None => println!("Active power plan: unavailable"),
                }
                match &snap.high_performance_plan_id {
                    Some(id) => println!("High-performance plan: {id}"),
                    None => println!(
                        "High-performance plan: not available on this host (Modern Standby or unsupported)"
                    ),
                }
                if !snap.available_power_plans.is_empty() {
                    println!(
                        "Available power plans ({}):",
                        snap.available_power_plans.len()
                    );
                    for plan in &snap.available_power_plans {
                        println!("  - {} ({})", plan.name, plan.id);
                    }
                }
                if !snap.can_elevate_process_priority {
                    println!(
                        "Process priority: Normal (elevating priority requires RLIMIT_NICE/CAP_SYS_NICE or root on this OS)"
                    );
                }
                println!("Restore journal: {}", snap.journal_path.display());
                if let Some(err) = &snap.journal_error {
                    eprintln!("Restore journal error: {err}");
                }
                println!(
                    "Pending journal entries: {}",
                    snap.pending_journal_entries.len()
                );
                for entry in &snap.pending_journal_entries {
                    let action_desc = match &entry.action {
                        speedia_core::restore::RestoreAction::PowerPlan {
                            original_plan_name,
                            original_plan_id,
                            target_plan_name,
                            target_plan_id,
                        } => {
                            let target = target_plan_name.as_deref().unwrap_or(target_plan_id);
                            format!(
                                "power_plan: restore '{original_plan_name}' ({original_plan_id}) from '{target}'"
                            )
                        }
                        speedia_core::restore::RestoreAction::ProcessPriority {
                            pid,
                            original_priority,
                            target_priority,
                        } => format!(
                            "process_priority: PID {pid} ({target_priority} -> {original_priority})"
                        ),
                    };
                    println!("  - [{}] {action_desc}", entry.id);
                }
            }
            if snap.journal_error.is_some() {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            }
        }
        SystemCommand::Recover { dry_run, json } => {
            let guard = SystemGuard::new(paths.restore_journal_path(), platform, dry_run);
            let report = guard.recover_on_startup();
            if json {
                match serde_json::to_string_pretty(&report) {
                    Ok(out) => println!("{out}"),
                    Err(err) => {
                        eprintln!("Failed to serialize recovery report: {err}");
                        return ExitCode::FAILURE;
                    }
                }
            } else {
                print_recovery_report(&report);
            }
            recovery_exit_code(&report, dry_run)
        }
    }
}

fn recovery_exit_code(report: &RecoveryReport, dry_run: bool) -> ExitCode {
    if report.journal_error.is_some()
        || (!dry_run
            && report.found_pending_entries
            && !report.recovered
            && report.skipped_active_pids.is_empty())
    {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn print_recovery_report(report: &RecoveryReport) {
    if let Some(err) = &report.journal_error {
        eprintln!("Restore journal error: {err}");
    }
    if !report.found_pending_entries {
        println!("Restore journal is clean; no pending entries to recover.");
        return;
    }

    println!(
        "Startup recovery (dry_run={}, recovered={}, remaining_entries={}):",
        report.dry_run, report.recovered, report.remaining_entries
    );
    for action in &report.restored_actions {
        println!("  [restored] {}", action.summary);
    }
    for rec in &report.dry_run_records {
        println!("  {}", rec.description);
    }
    for warning in &report.warnings {
        eprintln!("  Warning ({:?}): {}", warning.code, warning.message);
    }
}

fn handle_engine_command(action: EngineCommand) -> ExitCode {
    let Ok(paths) = resolve_cli_paths() else {
        return ExitCode::FAILURE;
    };
    match action {
        EngineCommand::List { json } => {
            let settings = load_cli_settings(&paths);
            let engines = discover_engines(&paths, &settings);
            if json {
                match serde_json::to_string_pretty(&engines) {
                    Ok(out) => println!("{out}"),
                    Err(err) => {
                        eprintln!("Failed to serialize engines: {err}");
                        return ExitCode::FAILURE;
                    }
                }
            } else {
                if engines.is_empty() {
                    println!("No llama-server binaries discovered.");
                    println!(
                        "Run `speedia-cli engine releases`, `speedia-cli engine download --backend vulkan`, and `speedia-cli engine accept <id>` to install one."
                    );
                } else {
                    println!("Discovered llama.cpp engines ({}):", engines.len());
                    for eng in engines {
                        println!(
                            "  [{}] {} | accepted={} | {}",
                            eng.id,
                            eng.label,
                            eng.accepted,
                            eng.binary_path.display()
                        );
                    }
                }
                if let Some(ollama_bin) =
                    discover_ollama_binary(settings.ollama_binary_path.as_deref())
                {
                    let version = probe_ollama_binary(&ollama_bin)
                        .ok()
                        .and_then(|p| p.version)
                        .unwrap_or_else(|| "unknown".to_owned());
                    let local_models = discover_local_ollama_models(None);
                    println!(
                        "Ollama engine: detected (v{version}, {} local model(s)) | {}",
                        local_models.len(),
                        ollama_bin.display()
                    );
                } else {
                    println!("Ollama engine: not found on PATH or standard install directories.");
                }
            }
            ExitCode::SUCCESS
        }
        EngineCommand::Releases { json } => {
            let (Ok(os), Ok(arch)) = (TargetOs::current(), TargetArch::current()) else {
                eprintln!("Unsupported OS or CPU architecture for llama.cpp releases.");
                return ExitCode::FAILURE;
            };
            match fetch_llama_release_catalog(os, arch) {
                Ok(catalog) => {
                    if json {
                        match serde_json::to_string_pretty(&catalog) {
                            Ok(out) => println!("{out}"),
                            Err(err) => {
                                eprintln!("Failed to serialize release catalog: {err}");
                                return ExitCode::FAILURE;
                            }
                        }
                    } else {
                        println!(
                            "Latest compatible llama.cpp release: {} (prerelease={})",
                            catalog.tag, catalog.prerelease
                        );
                        for opt in &catalog.assets {
                            println!(
                                "  - {:<8} ({}) | {} | {} | sha256={}",
                                opt.backend.as_str(),
                                opt.backend_detail,
                                opt.asset_name,
                                fmt_bytes(opt.size_bytes),
                                opt.sha256.as_deref().unwrap_or("missing (unverifiable)")
                            );
                            if let Some(comp) = &opt.companion_asset {
                                println!(
                                    "      + companion: {} | {} | sha256={}",
                                    comp.asset_name,
                                    fmt_bytes(comp.size_bytes),
                                    comp.sha256.as_deref().unwrap_or("missing (unverifiable)")
                                );
                            }
                        }
                    }
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("Failed to query llama.cpp releases: {err}");
                    ExitCode::FAILURE
                }
            }
        }
        EngineCommand::Download { backend } => {
            let (Ok(os), Ok(arch)) = (TargetOs::current(), TargetArch::current()) else {
                eprintln!("Unsupported OS or CPU architecture for llama.cpp download.");
                return ExitCode::FAILURE;
            };
            let catalog = match fetch_llama_release_catalog(os, arch) {
                Ok(c) => c,
                Err(err) => {
                    eprintln!("Failed to fetch release catalog: {err}");
                    return ExitCode::FAILURE;
                }
            };
            let target_backend: EngineBackend = backend.into();
            let Some(option) = select_asset_for_backend(&catalog, target_backend) else {
                eprintln!(
                    "No compatible asset found for backend '{target_backend}' in release {}.",
                    catalog.tag
                );
                return ExitCode::FAILURE;
            };
            println!(
                "Downloading {} ({}, {})...",
                option.asset_name,
                fmt_bytes(option.size_bytes),
                option.backend_detail
            );
            if let Some(comp) = &option.companion_asset {
                println!(
                    "Also downloading CUDA companion {} ({})...",
                    comp.asset_name,
                    fmt_bytes(comp.size_bytes)
                );
            }
            match download_and_install_asset(&paths, option) {
                Ok(entry) => {
                    println!(
                        "Installed '{}' -> {}",
                        entry.id,
                        entry.binary_path.display()
                    );
                    println!("Tag: {}", entry.tag);
                    println!("Asset: {}", entry.asset_name);
                    if entry.sha256_verified {
                        println!("SHA-256 verified against release: {}", entry.sha256);
                    } else {
                        println!("SHA-256 (unverified): {}", entry.sha256);
                    }
                    if let (Some(c_name), Some(c_sha)) =
                        (&entry.companion_asset_name, &entry.companion_sha256)
                    {
                        println!("Companion asset: {c_name} | SHA-256 verified: {c_sha}");
                    }
                    println!(
                        "Note: binary is NOT accepted for execution yet. Review tag, asset, and SHA-256 above, then run `speedia-cli engine accept {}` to allow running it.",
                        entry.id
                    );
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("Download/install failed: {err}");
                    ExitCode::FAILURE
                }
            }
        }
        EngineCommand::Accept { id } => match accept_installed_engine(&paths, &id) {
            Ok(entry) => {
                println!(
                    "Accepted managed engine '{}' ({} | {} | SHA-256: {}).",
                    entry.id, entry.tag, entry.asset_name, entry.sha256
                );
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("Failed to accept engine '{id}': {err}");
                ExitCode::FAILURE
            }
        },
        EngineCommand::Probe {
            engine,
            engine_bin,
            json,
        } => {
            if engine == CliEngineKind::Ollama {
                return handle_ollama_probe_command(&paths, engine_bin.as_deref(), json);
            }
            let binary = match resolve_active_server_binary(&paths, engine_bin.as_deref()) {
                Ok(bin) => bin,
                Err(err) => {
                    eprintln!("Could not locate engine binary: {err}");
                    return ExitCode::FAILURE;
                }
            };
            match probe_llama_server_for_paths(&paths, &binary) {
                Ok(result) => {
                    if json {
                        match serde_json::to_string_pretty(&result) {
                            Ok(out) => println!("{out}"),
                            Err(err) => {
                                eprintln!("Failed to serialize probe result: {err}");
                                return ExitCode::FAILURE;
                            }
                        }
                    } else {
                        println!("Binary: {}", result.binary_path.display());
                        println!(
                            "Version: {}",
                            result.version.as_deref().unwrap_or("unknown")
                        );
                        println!("Backends: {}", result.backends.join(", "));
                        println!(
                            "Supported flags: {} (flash-attn style: {:?})",
                            result.supported_flags.flags.len(),
                            result.supported_flags.flash_attn_style
                        );
                        println!(
                            "Fit support: --fit={} | llama-fit-params={}",
                            result.fit.has_fit_flag,
                            result
                                .fit
                                .fit_params_binary
                                .as_ref()
                                .map(|p| p.display().to_string())
                                .unwrap_or_else(|| "not found".to_owned())
                        );
                        for dev in &result.devices {
                            let vram = dev
                                .vram_total_bytes
                                .map(fmt_bytes)
                                .unwrap_or_else(|| "unknown".to_owned());
                            println!(
                                "  Device [{} | {}]: {} (VRAM: {vram})",
                                dev.id, dev.backend, dev.name
                            );
                        }
                    }
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("Probe failed for '{}': {err}", binary.display());
                    ExitCode::FAILURE
                }
            }
        }
    }
}

#[derive(Debug, Serialize)]
struct OllamaProbeJsonOutput {
    binary_path: PathBuf,
    version: Option<String>,
    host: String,
    port: u16,
    server_running: bool,
    models: Vec<OllamaModelInfo>,
}

fn handle_ollama_probe_command(
    paths: &SpeediaPaths,
    engine_bin: Option<&Path>,
    json: bool,
) -> ExitCode {
    let settings = load_cli_settings(paths);
    let explicit = engine_bin.or(settings.ollama_binary_path.as_deref());
    let Some(binary) = discover_ollama_binary(explicit) else {
        eprintln!(
            "Could not locate '{}' binary on PATH or standard install locations.",
            ollama_exe_name()
        );
        return ExitCode::FAILURE;
    };
    let probed = match probe_ollama_binary(&binary) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("Ollama probe failed for '{}': {err}", binary.display());
            return ExitCode::FAILURE;
        }
    };
    let port = if settings.ollama_port == 0 {
        DEFAULT_OLLAMA_PORT
    } else {
        settings.ollama_port
    };
    let (server_running, models) =
        match fetch_ollama_models(DEFAULT_HOST, port, Duration::from_secs(2)) {
            Ok(live) => (true, live),
            Err(_) => (false, probed.models),
        };

    if json {
        let output = OllamaProbeJsonOutput {
            binary_path: probed.binary_path,
            version: probed.version,
            host: DEFAULT_HOST.to_owned(),
            port,
            server_running,
            models,
        };
        match serde_json::to_string_pretty(&output) {
            Ok(out) => println!("{out}"),
            Err(err) => {
                eprintln!("Failed to serialize Ollama probe result: {err}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        println!("Engine: ollama");
        println!("Binary: {}", probed.binary_path.display());
        println!(
            "Version: {}",
            probed.version.as_deref().unwrap_or("unknown")
        );
        println!("Endpoint: http://{DEFAULT_HOST}:{port} (running: {server_running})");
        if models.is_empty() {
            println!("Local models: none discovered");
        } else {
            println!("Local models ({}):", models.len());
            for model in &models {
                let size = model
                    .size_bytes
                    .map(fmt_bytes)
                    .unwrap_or_else(|| "unknown size".to_owned());
                println!("  - {} ({size})", model.name);
            }
        }
    }
    ExitCode::SUCCESS
}

fn handle_run_ollama_command(args: RunArgs, paths: SpeediaPaths) -> ExitCode {
    let settings = load_cli_settings(&paths);
    let explicit_bin = args
        .engine_bin
        .as_deref()
        .or(settings.ollama_binary_path.as_deref());
    let discovered_bin = discover_ollama_binary(explicit_bin);
    let binary = match discovered_bin {
        Some(bin) => bin,
        None if args.dry_run && explicit_bin.is_none() => PathBuf::from(ollama_exe_name()),
        None => {
            if let Some(custom) = explicit_bin {
                eprintln!(
                    "Cannot launch Ollama: explicit binary path '{}' is missing or invalid.",
                    custom.display()
                );
            } else {
                eprintln!(
                    "Cannot launch Ollama: '{}' binary was not found. Install Ollama or pass --engine-bin <path>.",
                    ollama_exe_name()
                );
            }
            return ExitCode::FAILURE;
        }
    };

    let model_name = args
        .model
        .as_ref()
        .map(|p| p.to_string_lossy().trim().to_owned())
        .filter(|s| !s.is_empty());
    if let Some(ref name) = model_name
        && let Err(err) = validate_ollama_model_name(name)
    {
        eprintln!("Invalid Ollama model name '{name}': {err}");
        return ExitCode::FAILURE;
    }

    let default_port = if settings.ollama_port == 0 {
        DEFAULT_OLLAMA_PORT
    } else {
        settings.ollama_port
    };
    let kv = args.kv_type.map(KvCacheType::from);
    let mut resolved_profile_info: Option<(String, CliProfileSource, Option<PartialCacheNotice>)> =
        None;
    let mut config = if let Some(ref profile_id) = args.profile {
        let store = load_cli_profiles(&paths);
        let hardware = gather_hardware_for_paths(&paths, None);
        let cache_identity = BenchCacheIdentity::default();
        let resolution_ctx = CliProfileResolutionContext {
            paths: &paths,
            hardware: &hardware,
            model: None,
            server_probe: None,
            cache_identity: &cache_identity,
            host: args.host.as_deref().unwrap_or(DEFAULT_HOST),
            port: args.port.unwrap_or(default_port),
        };
        let resolved = match resolve_profile_by_id(&store, profile_id, &resolution_ctx) {
            Ok(p) => p,
            Err(err) => {
                eprintln!("Cannot resolve profile '{profile_id}': {err}");
                return ExitCode::FAILURE;
            }
        };
        resolved_profile_info = Some((
            resolved.profile.id.clone(),
            resolved.source,
            resolved.partial_cache.clone(),
        ));
        let mut cfg = resolved
            .profile
            .config_for_model(model_name.as_deref().unwrap_or_default());
        cfg.host = DEFAULT_HOST.to_owned();
        cfg.port = default_port;
        cfg
    } else {
        EngineConfig {
            model_path: model_name.clone().unwrap_or_default(),
            host: DEFAULT_HOST.to_owned(),
            port: default_port,
            ..EngineConfig::default()
        }
    };

    if let Some(host) = args.host {
        config.host = host;
    }
    if let Some(port) = args.port {
        config.port = port;
    }
    if let Some(ctx) = args.ctx {
        config.ctx_size = Some(ctx);
    }
    if let Some(threads) = args.threads {
        config.threads = Some(threads);
    }
    if let Some(ngl) = args.ngl {
        config.gpu_layers = Some(ngl);
    }
    if let Some(batch) = args.batch {
        config.batch_size = Some(batch);
    }
    if let Some(ubatch) = args.ubatch {
        config.ubatch_size = Some(ubatch);
    }
    if let Some(fa) = args.flash_attn {
        config.flash_attn = Some(fa.into());
    }
    if let Some(kv_val) = kv {
        config.cache_type_k = Some(kv_val);
        config.cache_type_v = Some(kv_val);
    }
    if args.no_mmap {
        config.no_mmap = true;
    }
    if args.mlock {
        config.mlock = true;
    }
    if args.cpu_moe {
        config.cpu_moe = true;
    }
    if let Some(n_cpu_moe) = args.n_cpu_moe {
        config.n_cpu_moe = Some(n_cpu_moe);
    }

    let built = match build_ollama_env(
        &binary.to_string_lossy(),
        &config,
        model_name.as_deref(),
        args.idle_timeout,
    ) {
        Ok(b) => b,
        Err(err) => {
            eprintln!("Invalid Ollama configuration: {err}");
            return ExitCode::FAILURE;
        }
    };

    let instance_lock = if args.dry_run {
        None
    } else {
        match InstanceLock::try_acquire(&paths.config_dir) {
            Ok(lock) => Some(lock),
            Err(err) => {
                eprintln!("Cannot start engine: {err}");
                return ExitCode::FAILURE;
            }
        }
    };

    let tuning = SystemTuningOptions {
        switch_power_plan: !args.no_power_plan,
        switch_power_plan_on_battery: args.allow_power_plan_on_battery,
        process_priority: args.priority.into(),
        dry_run: args.dry_run || args.system_dry_run,
    };
    let guard = Arc::new(SystemGuard::new(
        paths.restore_journal_path(),
        Arc::from(current_platform()),
        tuning.dry_run,
    ));

    if let Some(recovery) = run_startup_recovery_if_applicable(&guard, tuning.dry_run) {
        eprintln!(
            "Notice: detected pending restore journal entries from a previous unexpected shutdown."
        );
        print_recovery_report(&recovery);
    }

    let manager = EngineManager::with_system_guard(paths, Arc::clone(&guard));
    if let Some(lock) = instance_lock {
        manager.adopt_instance_lock(lock);
    }

    println!("Engine: ollama");
    if let Some(ref name) = model_name {
        println!("Model: {name}");
    }
    if let Some((profile_id, source, _)) = &resolved_profile_info {
        println!("Profile: {profile_id} (source: {})", source.as_label());
    }
    println!("Environment:");
    for (k, v) in &built.env_vars {
        println!("  {k}={v}");
    }
    println!("Command: {}", format_command_line(&built.args));
    for omitted in &built.omitted_flags {
        eprintln!(
            "Note: parameter '{}' ({}) not applied with Ollama: {}",
            omitted.flag, omitted.param, omitted.reason
        );
    }

    if args.dry_run {
        print!("{}", format_dry_run_safety_output(&guard, &tuning));
        return ExitCode::SUCCESS;
    }

    let ctrl_c_pressed = Arc::new(AtomicBool::new(false));
    let ctrl_c_flag = Arc::clone(&ctrl_c_pressed);
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<()>(1);
    std::thread::spawn(move || {
        if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            rt.block_on(async move {
                let first = tokio::signal::ctrl_c();
                tokio::pin!(first);
                let _ = ready_tx.send(());
                let _ = first.await;
                ctrl_c_flag.store(true, Ordering::SeqCst);
                while tokio::signal::ctrl_c().await.is_ok() {
                    ctrl_c_flag.store(true, Ordering::SeqCst);
                }
            });
        } else {
            let _ = ready_tx.send(());
        }
    });
    let _ = ready_rx.recv_timeout(Duration::from_secs(2));

    let options = LifecycleOptions {
        idle_timeout_secs: args.idle_timeout,
        auto_restart: AutoRestartConfig {
            enabled: args.auto_restart,
            max_attempts: args.max_restarts,
            backoff_ms: 500,
        },
        startup_timeout_secs: 120,
        system_tuning: tuning,
        require_api_key: true,
    };

    if let Err(err) = manager.start_ollama(&binary, config, model_name, options) {
        eprintln!("Failed to start Ollama: {err}");
        return ExitCode::FAILURE;
    }

    let mut next_seq = 1_u64;
    let mut announced_running = false;
    let mut exit_code = ExitCode::SUCCESS;

    loop {
        let log_snap = manager.logs_since(Some(next_seq), 200);
        next_seq = log_snap.next_seq;
        for entry in log_snap.lines {
            println!("[{:?}] {}", entry.stream, entry.line);
        }

        let snap = manager.snapshot();
        match &snap.status {
            EngineStatus::Running { pid, endpoint } if !announced_running => {
                announced_running = true;
                println!(
                    "Ollama ready at {endpoint} (PID: {}). Press Ctrl+C to stop.",
                    pid.map_or_else(|| "unknown".to_owned(), |p| p.to_string())
                );
            }
            EngineStatus::Stopped => {
                if let Some(note) = &snap.last_note {
                    println!("Engine stopped: {note}");
                }
                break;
            }
            EngineStatus::Failed { reason } => {
                eprintln!("Engine failed: {reason}");
                exit_code = ExitCode::FAILURE;
                break;
            }
            _ => {}
        }

        if ctrl_c_pressed.load(Ordering::SeqCst) {
            println!("Stopping Ollama...");
            let _ = manager.stop();
            break;
        }

        std::thread::sleep(Duration::from_millis(200));
    }

    let final_logs = manager.logs_since(Some(next_seq), 200);
    for entry in final_logs.lines {
        println!("[{:?}] {}", entry.stream, entry.line);
    }

    exit_code
}

fn handle_run_command(args: RunArgs) -> ExitCode {
    let Ok(paths) = resolve_cli_paths() else {
        return ExitCode::FAILURE;
    };
    if args.engine == CliEngineKind::Ollama {
        return handle_run_ollama_command(args, paths);
    }
    let Some(model_path) = args.model.clone() else {
        eprintln!(
            "Missing required GGUF model path. Pass a local .gguf file or use `--engine ollama`."
        );
        return ExitCode::FAILURE;
    };
    let binary = match resolve_active_server_binary(&paths, args.engine_bin.as_deref()) {
        Ok(bin) => bin,
        Err(err) => {
            eprintln!("Cannot launch engine: {err}");
            return ExitCode::FAILURE;
        }
    };

    let kv = args.kv_type.map(KvCacheType::from);
    let mut resolved_profile_info: Option<(String, CliProfileSource, Option<PartialCacheNotice>)> =
        None;
    let mut config = if let Some(ref profile_id) = args.profile {
        let store = load_cli_profiles(&paths);
        let model_info = match read_model_info(&model_path) {
            Ok(m) => m,
            Err(err) => {
                eprintln!("Error reading model '{}': {err}", model_path.display());
                return ExitCode::FAILURE;
            }
        };
        let settings = load_cli_settings(&paths);
        let hardware = gather_hardware_for_paths(&paths, Some(&binary));
        let server_probe = probe_llama_server_for_paths(&paths, &binary).ok();
        let cache_identity =
            resolve_bench_cache_identity(&paths, Some(&binary), server_probe.as_ref());
        let resolution_ctx = CliProfileResolutionContext {
            paths: &paths,
            hardware: &hardware,
            model: Some(&model_info),
            server_probe: server_probe.as_ref(),
            cache_identity: &cache_identity,
            host: args.host.as_deref().unwrap_or(&settings.host),
            port: args.port.unwrap_or(settings.port),
        };
        let resolved = match resolve_profile_by_id(&store, profile_id, &resolution_ctx) {
            Ok(p) => p,
            Err(err) => {
                eprintln!("Cannot resolve profile '{profile_id}': {err}");
                return ExitCode::FAILURE;
            }
        };
        resolved_profile_info = Some((
            resolved.profile.id.clone(),
            resolved.source,
            resolved.partial_cache.clone(),
        ));
        resolved
            .profile
            .config_for_model(&model_path.to_string_lossy())
    } else {
        let mut base = EngineConfig::new(model_path.to_string_lossy().into_owned());
        base.host = DEFAULT_HOST.to_owned();
        base.port = DEFAULT_PORT;
        base
    };

    if let Some(host) = args.host {
        config.host = host;
    }
    if let Some(port) = args.port {
        config.port = port;
    }
    if let Some(ctx) = args.ctx {
        config.ctx_size = Some(ctx);
    }
    if let Some(threads) = args.threads {
        config.threads = Some(threads);
    }
    if let Some(ngl) = args.ngl {
        config.gpu_layers = Some(ngl);
    }
    if let Some(batch) = args.batch {
        config.batch_size = Some(batch);
    }
    if let Some(ubatch) = args.ubatch {
        config.ubatch_size = Some(ubatch);
    }
    if let Some(fa) = args.flash_attn {
        config.flash_attn = Some(fa.into());
    }
    if let Some(kv_val) = kv {
        config.cache_type_k = Some(kv_val);
        config.cache_type_v = Some(kv_val);
    }
    if args.no_mmap {
        config.no_mmap = true;
    }
    if args.mlock {
        config.mlock = true;
    }
    if args.cpu_moe {
        config.cpu_moe = true;
    }
    if let Some(n_cpu_moe) = args.n_cpu_moe {
        config.n_cpu_moe = Some(n_cpu_moe);
    }

    let instance_lock = if args.dry_run {
        None
    } else {
        match InstanceLock::try_acquire(&paths.config_dir) {
            Ok(lock) => Some(lock),
            Err(err) => {
                eprintln!("Cannot start engine: {err}");
                return ExitCode::FAILURE;
            }
        }
    };

    let tuning = SystemTuningOptions {
        switch_power_plan: !args.no_power_plan,
        switch_power_plan_on_battery: args.allow_power_plan_on_battery,
        process_priority: args.priority.into(),
        dry_run: args.dry_run || args.system_dry_run,
    };
    let guard = Arc::new(SystemGuard::new(
        paths.restore_journal_path(),
        Arc::from(current_platform()),
        tuning.dry_run,
    ));

    if let Some(recovery) = run_startup_recovery_if_applicable(&guard, tuning.dry_run) {
        eprintln!(
            "Notice: detected pending restore journal entries from a previous unexpected shutdown."
        );
        print_recovery_report(&recovery);
    }

    let manager = EngineManager::with_system_guard(paths, Arc::clone(&guard));
    if let Some(lock) = instance_lock {
        manager.adopt_instance_lock(lock);
    }
    let preview = match manager.preview_command(&binary, &config) {
        Ok(res) => res,
        Err(err) => {
            eprintln!("Invalid command configuration: {err}");
            return ExitCode::FAILURE;
        }
    };

    if let Some((profile_id, source, partial_cache)) = &resolved_profile_info {
        match (source, partial_cache) {
            (CliProfileSource::Cache, Some(notice)) => {
                println!(
                    "Profile: {profile_id} (source: partial cache, {} of {} steps)",
                    notice.steps_done, notice.steps_total
                );
                println!(
                    "Notice: partial result ({} of {} steps); run `speedia-cli bench --resume` to complete it.",
                    notice.steps_done, notice.steps_total
                );
            }
            (CliProfileSource::Heuristic, _) => {
                println!("Profile: {profile_id} (source: heuristic profile, no cached autotune)");
            }
            _ => {
                println!("Profile: {profile_id} (source: {})", source.as_label());
            }
        }
    }
    println!("Command: {}", format_command_line(&preview.args));
    for omitted in &preview.omitted_flags {
        eprintln!(
            "Warning: omitted unsupported flag '{}' ({}): {}",
            omitted.flag, omitted.param, omitted.reason
        );
    }

    if args.dry_run {
        print!("{}", format_dry_run_safety_output(&guard, &tuning));
        return ExitCode::SUCCESS;
    }

    // Arm the Ctrl+C handler BEFORE starting the engine (and keep it active across shutdown)
    // so early or repeated Ctrl+C presses never abort before SystemGuard::restore_all() finishes.
    let ctrl_c_pressed = Arc::new(AtomicBool::new(false));
    let ctrl_c_flag = Arc::clone(&ctrl_c_pressed);
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<()>(1);
    std::thread::spawn(move || {
        if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            rt.block_on(async move {
                let first = tokio::signal::ctrl_c();
                tokio::pin!(first);
                let _ = ready_tx.send(());
                let _ = first.await;
                ctrl_c_flag.store(true, Ordering::SeqCst);
                // Continue swallowing subsequent Ctrl+C signals while manager.stop() restores OS state.
                while tokio::signal::ctrl_c().await.is_ok() {
                    ctrl_c_flag.store(true, Ordering::SeqCst);
                }
            });
        } else {
            let _ = ready_tx.send(());
        }
    });
    let _ = ready_rx.recv_timeout(Duration::from_secs(2));

    let options = LifecycleOptions {
        idle_timeout_secs: args.idle_timeout,
        auto_restart: AutoRestartConfig {
            enabled: args.auto_restart,
            max_attempts: args.max_restarts,
            backoff_ms: 500,
        },
        startup_timeout_secs: 120,
        system_tuning: tuning,
        require_api_key: true,
    };

    if let Err(err) = manager.start(&binary, config, options) {
        eprintln!("Failed to start engine: {err}");
        return ExitCode::FAILURE;
    }

    let mut next_seq = 1_u64;
    let mut announced_running = false;
    let mut exit_code = ExitCode::SUCCESS;

    loop {
        let log_snap = manager.logs_since(Some(next_seq), 200);
        next_seq = log_snap.next_seq;
        for entry in log_snap.lines {
            println!("[{:?}] {}", entry.stream, entry.line);
        }

        let snap = manager.snapshot();
        match &snap.status {
            EngineStatus::Running { pid, endpoint } if !announced_running => {
                announced_running = true;
                println!(
                    "Engine ready at {endpoint} (PID: {}). Press Ctrl+C to stop.",
                    pid.map_or_else(|| "unknown".to_owned(), |p| p.to_string())
                );
            }
            EngineStatus::Stopped => {
                if let Some(note) = &snap.last_note {
                    println!("Engine stopped: {note}");
                }
                break;
            }
            EngineStatus::Failed { reason } => {
                eprintln!("Engine failed: {reason}");
                exit_code = ExitCode::FAILURE;
                break;
            }
            _ => {}
        }

        if ctrl_c_pressed.load(Ordering::SeqCst) {
            println!("Stopping engine...");
            let _ = manager.stop();
            break;
        }

        std::thread::sleep(Duration::from_millis(200));
    }

    let final_logs = manager.logs_since(Some(next_seq), 200);
    for entry in final_logs.lines {
        println!("[{:?}] {}", entry.stream, entry.line);
    }

    exit_code
}

fn run_startup_recovery_if_applicable(
    guard: &SystemGuard,
    dry_run: bool,
) -> Option<RecoveryReport> {
    // T-08: In --dry-run / --system-dry-run mode the restore journal is never modified during this
    // run, so do not emit repeated "previous unexpected shutdown" notices.
    if dry_run {
        return None;
    }
    let recovery = guard.recover_on_startup();
    recovery.found_pending_entries.then_some(recovery)
}

fn format_dry_run_safety_output(guard: &SystemGuard, tuning: &SystemTuningOptions) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    let sim_apply = guard.apply_for_engine(0, tuning);
    for rec in &sim_apply.dry_run_records {
        let _ = writeln!(out, "{}", rec.description);
    }
    for w in &sim_apply.warnings {
        let _ = writeln!(out, "Safety note ({:?}): {}", w.code, w.message);
    }
    let sim_restore = guard.restore_all();
    for rec in &sim_restore.dry_run_records {
        let _ = writeln!(out, "{}", rec.description);
    }
    out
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

fn handle_bench_command(args: BenchArgs) -> ExitCode {
    let Ok(paths) = resolve_cli_paths() else {
        return ExitCode::FAILURE;
    };
    let model = match read_model_info(&args.model) {
        Ok(m) => m,
        Err(err) => {
            eprintln!("Error reading model '{}': {err}", args.model.display());
            return ExitCode::FAILURE;
        }
    };

    let settings = load_cli_settings(&paths);
    let hardware = gather_hardware_for_paths(&paths, args.bench_bin.as_deref());
    let supported_server_flags = resolve_supported_flags(&paths, args.bench_bin.as_deref());

    let cancel_flag = Arc::new(AtomicBool::new(false));
    let ctrl_c_flag = Arc::clone(&cancel_flag);
    std::thread::spawn(move || {
        if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            let _ = rt.block_on(tokio::signal::ctrl_c());
            ctrl_c_flag.store(true, Ordering::SeqCst);
        }
    });

    let time_budget_explicit = args.budget_secs.is_some();
    let options = TunerOptions {
        goal: args.goal.into(),
        time_budget_secs: args
            .budget_secs
            .unwrap_or(DEFAULT_TIME_BUDGET_SECS)
            .clamp(MIN_TIME_BUDGET_SECS, MAX_TIME_BUDGET_SECS),
        time_budget_explicit,
        allow_kv_quality_loss: args.allow_kv_quality_loss,
        force_rerun: args.no_cache,
        resume: args.resume,
        extended_thermal_test: args.extended_thermal,
        repetitions_override: args.repetitions,
        n_prompt_override: args.n_prompt,
        n_gen_override: args.n_gen,
        host: settings.host,
        port: settings.port,
    };

    if !args.json {
        let budget_label = if time_budget_explicit {
            format!("{}s", options.time_budget_secs)
        } else {
            format!("{}s (adaptive up to 1800s)", options.time_budget_secs)
        };
        println!(
            "Autotuning '{}' ({}) | goal: {:?} | budget: {budget_label}",
            model
                .metadata
                .name
                .as_deref()
                .unwrap_or(&model.metadata.architecture),
            model.metadata.quantization.display_name(),
            options.goal
        );
        println!("Press Ctrl+C to cancel cleanly and save a resumable checkpoint.");
    }

    let json_mode = args.json;
    let mut last_progress_line: Option<String> = None;
    let outcome = match run_autotune_with_engine(
        &paths,
        args.bench_bin.as_deref(),
        &hardware,
        &model,
        supported_server_flags.as_ref(),
        options,
        cancel_flag,
        |ev| {
            if !json_mode {
                if let Some(line) = format_tuner_progress_line(&ev, &mut last_progress_line) {
                    println!("{line}");
                }
                if let Some(notice) = ev.notice.as_deref() {
                    println!("  Note: {notice}");
                }
            }
        },
    ) {
        Ok(o) => o,
        Err(err) => {
            eprintln!("Autotuning failed: {err}");
            return ExitCode::FAILURE;
        }
    };

    match outcome {
        TunerOutcome::Cancelled { checkpoint } => {
            if args.json {
                match serde_json::to_string_pretty(&checkpoint) {
                    Ok(out) => println!("{out}"),
                    Err(err) => {
                        eprintln!("Failed to serialize checkpoint: {err}");
                        return ExitCode::FAILURE;
                    }
                }
            } else {
                println!(
                    "\nAutotuning cancelled after {} trial(s). Checkpoint saved.",
                    checkpoint.completed_trials.len()
                );
                println!("Run again with `--resume` to continue from the saved checkpoint.");
            }
            ExitCode::FAILURE
        }
        TunerOutcome::Completed(report) => {
            if args.json {
                match serde_json::to_string_pretty(&report) {
                    Ok(out) => println!("{out}"),
                    Err(err) => {
                        eprintln!("Failed to serialize tuner report: {err}");
                        return ExitCode::FAILURE;
                    }
                }
            } else {
                print_tuner_report(&report);
            }
            ExitCode::SUCCESS
        }
    }
}

fn format_tuner_progress_line(
    ev: &speedia_core::tuner::TunerProgressEvent,
    last_printed: &mut Option<String>,
) -> Option<String> {
    if ev.phase == TunerStep::Completed {
        return None;
    }
    // Skip pre-trial "starting..." events (which carry no new measurement) so each candidate
    // prints once with its result rather than twice consecutively with the same step label.
    if ev.last_trial.is_none() && ev.phase != TunerStep::GeneratingProfiles {
        return None;
    }

    let trial_info = ev.last_trial.as_ref().map_or_else(String::new, |trial| {
        let outcome = match trial.outcome {
            speedia_core::tuner::TrialOutcome::Baseline => "baseline",
            speedia_core::tuner::TrialOutcome::Accepted => "accepted",
            speedia_core::tuner::TrialOutcome::RejectedNoise => "noise",
            speedia_core::tuner::TrialOutcome::RejectedSlower => "slower",
            speedia_core::tuner::TrialOutcome::OutOfMemory => "oom",
            speedia_core::tuner::TrialOutcome::Failed => "failed",
        };
        match &trial.measurement {
            Some(m) => format!(
                " -> {:.1} tok/s gen, {:.1} tok/s pp ({outcome})",
                m.tg_tokens_per_sec, m.pp_tokens_per_sec
            ),
            None => format!(" -> ({outcome})"),
        }
    });
    let best_info = ev
        .best_tg
        .map(|tg| format!(" | best={tg:.1} tok/s"))
        .unwrap_or_default();
    let line = format!(
        "  [{}/{} {:>3.0}%] {}{trial_info}{best_info}",
        ev.completed_trials, ev.estimated_total_trials, ev.percent, ev.current_candidate_label
    );
    if last_printed.as_deref() == Some(line.as_str()) {
        return None;
    }
    *last_printed = Some(line.clone());
    Some(line)
}

fn format_profile_flags_summary(cfg: &EngineConfig) -> String {
    let mut parts = Vec::new();
    if let Some(t) = cfg.threads {
        parts.push(format!("-t {t}"));
    }
    if let Some(c) = cfg.ctx_size {
        parts.push(format!("-c {c}"));
    }
    if let Some(ngl) = cfg.gpu_layers {
        parts.push(format!("-ngl {ngl}"));
    }
    if let Some(b) = cfg.batch_size {
        parts.push(format!("-b {b}"));
    }
    if let Some(ub) = cfg.ubatch_size {
        parts.push(format!("-ub {ub}"));
    }
    if let Some(fa) = cfg.flash_attn {
        parts.push(format!("-fa {}", fa.llama_flag_value()));
    }
    if let Some(ctk) = cfg.cache_type_k {
        parts.push(format!("-ctk {}", ctk.llama_flag_value()));
    }
    if let Some(ctv) = cfg.cache_type_v {
        parts.push(format!("-ctv {}", ctv.llama_flag_value()));
    }
    if cfg.no_op_offload
        && let Some(spec) =
            speedia_core::catalog::ParamCatalog::default_catalog().get("no_op_offload")
    {
        parts.push(spec.flag.clone());
    }
    if parts.is_empty() {
        "defaults (auto)".to_owned()
    } else {
        parts.join(" ")
    }
}

fn format_profile_suggest_text(result: &HeuristicResult) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    let _ = writeln!(out, "Goal: {:?}", result.goal);
    let _ = writeln!(
        out,
        "Threads: {} | Ctx: {} | NGL: {} | FA: {} | KV: {}/{} | no_mmap={} mlock={} cpu_moe={}",
        result
            .config
            .threads
            .map_or_else(|| "auto".to_owned(), |v| v.to_string()),
        result
            .config
            .ctx_size
            .map_or_else(|| "auto".to_owned(), |v| v.to_string()),
        result
            .config
            .gpu_layers
            .map_or_else(|| "auto".to_owned(), |v| v.to_string()),
        result
            .config
            .flash_attn
            .map_or("auto", FlashAttnMode::llama_flag_value),
        result
            .config
            .cache_type_k
            .map_or("auto", KvCacheType::llama_flag_value),
        result
            .config
            .cache_type_v
            .map_or("auto", KvCacheType::llama_flag_value),
        result.config.no_mmap,
        result.config.mlock,
        result.config.cpu_moe
    );
    for note in &result.notes {
        let _ = writeln!(out, "  Note: {}", note.message);
    }
    out
}

fn format_profile_list_text(
    active_profile_id: &str,
    profiles: &[CliResolvedProfileEntry],
    has_model: bool,
    has_cached_builtins: bool,
    partial_cache: Option<&PartialCacheNotice>,
) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    let _ = writeln!(out, "Active profile: {active_profile_id}");
    if let Some(notice) = partial_cache {
        let _ = writeln!(
            out,
            "Notice: partial result ({} of {} steps); run `speedia-cli bench --resume` to complete it.",
            notice.steps_done, notice.steps_total
        );
    } else if has_model && !has_cached_builtins {
        let _ = writeln!(
            out,
            "Notice: heuristic profile, no cached autotune found for this model."
        );
    }
    for entry in profiles {
        let marker = if entry.resolved.profile.id == active_profile_id {
            "*"
        } else {
            " "
        };
        let kind = if entry.resolved.profile.builtin {
            if entry.source == CliProfileSource::Cache && partial_cache.is_some() {
                "builtin, partial cache".to_owned()
            } else {
                format!("builtin, {}", entry.source.as_label())
            }
        } else {
            entry.source.as_label().to_owned()
        };
        let speed_suffix =
            entry
                .resolved
                .profile
                .bench_result
                .as_ref()
                .map_or_else(String::new, |br| {
                    let (prefix, tag) = if br.is_estimated {
                        ("~", "estimated")
                    } else {
                        ("", "measured")
                    };
                    format!(
                        " | {prefix}{:.1} tok/s gen, {prefix}{:.1} tok/s pp [{tag}]",
                        br.tg_tokens_per_sec, br.pp_tokens_per_sec
                    )
                });
        let _ = writeln!(
            out,
            "{marker} [{}] {} ({kind}) - ctx={} threads={} ngl={}{speed_suffix}",
            entry.resolved.profile.id,
            entry.resolved.profile.name,
            entry
                .resolved
                .profile
                .config
                .ctx_size
                .map_or_else(|| "auto".to_owned(), |v| v.to_string()),
            entry
                .resolved
                .profile
                .config
                .threads
                .map_or_else(|| "auto".to_owned(), |v| v.to_string()),
            entry
                .resolved
                .profile
                .config
                .gpu_layers
                .map_or_else(|| "auto".to_owned(), |v| v.to_string()),
        );
    }
    out
}

fn format_tuner_report_text(report: &TunerReport) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "Result: ~{:.1} tok/s gen | {:.1} tok/s prompt ({})",
        report.chosen_tg_tps,
        report.chosen_pp_tps,
        if report.from_cache {
            if report.completed && !report.budget_exhausted {
                "loaded from cache"
            } else {
                "loaded from partial cache"
            }
        } else {
            "freshly benchmarked"
        }
    );
    if let (Some(def_tg), Some(def_pp)) = (report.defaults_tg_tps, report.defaults_pp_tps) {
        let def_tg_delta = report.tg_delta_vs_defaults_percent.unwrap_or(0.0);
        let def_pp_delta = report.pp_delta_vs_defaults_percent.unwrap_or(0.0);
        let verdict = if report.defaults_were_already_best {
            "llama.cpp defaults are already optimal for this model and machine"
        } else {
            "tuned vs llama.cpp defaults"
        };
        let _ = writeln!(
            out,
            "Baseline (llama.cpp defaults): {:.1} tok/s gen | {:.1} tok/s prompt | Delta: {:+.1}% gen / {:+.1}% pp ({verdict})",
            def_tg, def_pp, def_tg_delta, def_pp_delta
        );
    } else {
        let _ = writeln!(
            out,
            "Baseline (llama.cpp defaults): unavailable (out of memory or failed; using heuristic reference)"
        );
    }
    let heur_verdict = if report.heuristic_was_already_best {
        "heuristic was already optimal"
    } else if report.defaults_were_already_best {
        "defaults outperformed or matched heuristic"
    } else {
        "tuned vs heuristic"
    };
    let _ = writeln!(
        out,
        "Baseline (6.6 heuristic): {:.1} tok/s gen | {:.1} tok/s prompt | Delta: {:+.1}% gen / {:+.1}% pp ({heur_verdict})",
        report.baseline_tg_tps,
        report.baseline_pp_tps,
        report.tg_delta_vs_heuristic_percent,
        report.pp_delta_vs_heuristic_percent
    );
    let done = report
        .steps_done
        .unwrap_or_else(|| u32::try_from(report.trials.len()).unwrap_or(0));
    let total = report.steps_total.unwrap_or(done).max(done);
    if report.from_cache {
        if report.completed && !report.budget_exhausted {
            let _ = writeln!(
                out,
                "Cache: loaded complete result from bench_cache.json (use `--no-cache` to re-run)."
            );
        } else {
            let _ = writeln!(
                out,
                "Cache: loaded partial result ({done} of {total} steps) from bench_cache.json; run `speedia-cli bench --resume` to complete it."
            );
        }
    } else if report.completed && !report.budget_exhausted {
        if report.saved_to_cache {
            let _ = writeln!(
                out,
                "Cache: saved complete result ({done} of {total} steps) to bench_cache.json."
            );
        } else {
            let _ = writeln!(out, "Cache: complete result was not persisted to cache.");
        }
    } else if report.saved_to_cache {
        let _ = writeln!(
            out,
            "Cache: saved partial result ({done} of {total} steps) to bench_cache.json; run `speedia-cli bench --resume` to complete it."
        );
    } else {
        let _ = writeln!(
            out,
            "Cache: partial result ({done} of {total} steps) was not saved (existing complete cache entry preserved); run `speedia-cli bench --resume` to finish."
        );
    }
    if report.throttling_detected {
        let _ = writeln!(
            out,
            "Warning: thermal/power throttling detected across repetitions (>10% drop)."
        );
    }
    for warn in &report.warnings {
        let _ = writeln!(out, "Note: {warn}");
    }
    let _ = writeln!(out);
    let _ = writeln!(out, "Generated Profiles:");
    for entry in &report.profiles {
        let br = entry.profile.bench_result.as_ref();
        let is_estimated = entry.estimated_only || br.is_some_and(|b| b.is_estimated);
        let speed_display = match br {
            Some(b) => {
                let (prefix, tag) = if is_estimated {
                    ("~", "estimated")
                } else {
                    ("", "measured")
                };
                format!(
                    "{prefix}{:.1} tok/s gen | {prefix}{:.1} tok/s pp [{tag}]",
                    b.tg_tokens_per_sec, b.pp_tokens_per_sec
                )
            }
            None => "unmeasured [estimated]".to_owned(),
        };
        let flags_summary = format_profile_flags_summary(&entry.profile.config);
        let _ = writeln!(
            out,
            "  - [{}] {} | {speed_display} | {flags_summary} | priority={}",
            entry.profile.id, entry.profile.name, entry.recommended_priority
        );
    }
    if !report.alternatives.is_empty() {
        let _ = writeln!(out);
        let _ = writeln!(out, "Alternatives:");
        for alt in &report.alternatives {
            let _ = writeln!(
                out,
                "  - {} [{} | fits={}]",
                alt.label,
                if alt.is_measured {
                    "measured"
                } else {
                    "estimated"
                },
                alt.fits
            );
        }
    }
    out
}

fn print_tuner_report(report: &TunerReport) {
    print!("{}", format_tuner_report_text(report));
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

        let run = Cli::try_parse_from([
            "speedia-cli",
            "run",
            "model.gguf",
            "--port",
            "8090",
            "--ctx",
            "4096",
            "--ngl",
            "20",
            "--flash-attn",
            "on",
            "--idle-timeout",
            "300",
            "--dry-run",
        ])
        .expect("parse run");
        assert!(matches!(run.command, Command::Run(_)));

        let eng_list =
            Cli::try_parse_from(["speedia-cli", "engine", "list", "--json"]).expect("engine list");
        assert!(matches!(
            eng_list.command,
            Command::Engine {
                action: EngineCommand::List { json: true }
            }
        ));

        let eng_dl =
            Cli::try_parse_from(["speedia-cli", "engine", "download", "--backend", "vulkan"])
                .expect("engine download");
        assert!(matches!(
            eng_dl.command,
            Command::Engine {
                action: EngineCommand::Download {
                    backend: CliBackend::Vulkan,
                }
            }
        ));

        let sys_status = Cli::try_parse_from(["speedia-cli", "system", "status", "--json"])
            .expect("system status");
        assert!(matches!(
            sys_status.command,
            Command::System {
                action: SystemCommand::Status { json: true }
            }
        ));

        let sys_recover = Cli::try_parse_from(["speedia-cli", "system", "recover", "--dry-run"])
            .expect("system recover");
        assert!(matches!(
            sys_recover.command,
            Command::System {
                action: SystemCommand::Recover {
                    dry_run: true,
                    json: false
                }
            }
        ));

        let run_safety = Cli::try_parse_from([
            "speedia-cli",
            "run",
            "model.gguf",
            "--no-power-plan",
            "--priority",
            "high",
            "--system-dry-run",
        ])
        .expect("run safety flags");
        assert!(matches!(
            run_safety.command,
            Command::Run(RunArgs {
                no_power_plan: true,
                priority: CliPriority::High,
                system_dry_run: true,
                ..
            })
        ));

        assert!(
            Cli::try_parse_from(["speedia-cli", "run", "model.gguf", "--priority", "realtime"])
                .is_err(),
            "realtime priority must never be accepted"
        );

        let prof_list = Cli::try_parse_from(["speedia-cli", "profile", "list", "--json"])
            .expect("profile list");
        assert!(matches!(
            prof_list.command,
            Command::Profile {
                action: ProfileCommand::List { json: true, .. }
            }
        ));

        let prof_suggest = Cli::try_parse_from([
            "speedia-cli",
            "profile",
            "suggest",
            "model.gguf",
            "--goal",
            "long-context",
            "--json",
        ])
        .expect("profile suggest");
        assert!(matches!(
            prof_suggest.command,
            Command::Profile {
                action: ProfileCommand::Suggest {
                    goal: CliGoal::LongContext,
                    json: true,
                    ..
                }
            }
        ));

        let prof_use = Cli::try_parse_from(["speedia-cli", "profile", "use", "builtin:fast"])
            .expect("profile use");
        assert!(matches!(
            prof_use.command,
            Command::Profile {
                action: ProfileCommand::Use { .. }
            }
        ));

        let prof_export = Cli::try_parse_from([
            "speedia-cli",
            "profile",
            "export",
            "builtin:fast",
            "out.json",
        ])
        .expect("profile export");
        assert!(matches!(
            prof_export.command,
            Command::Profile {
                action: ProfileCommand::Export { .. }
            }
        ));

        let prof_import = Cli::try_parse_from(["speedia-cli", "profile", "import", "in.json"])
            .expect("profile import");
        assert!(matches!(
            prof_import.command,
            Command::Profile {
                action: ProfileCommand::Import { .. }
            }
        ));

        let run_profile = Cli::try_parse_from([
            "speedia-cli",
            "run",
            "model.gguf",
            "--profile",
            "builtin:lightweight",
            "--dry-run",
        ])
        .expect("run --profile");
        assert!(matches!(
            run_profile.command,
            Command::Run(RunArgs {
                profile: Some(_),
                dry_run: true,
                ..
            })
        ));

        let bench_cmd = Cli::try_parse_from([
            "speedia-cli",
            "bench",
            "model.gguf",
            "--goal",
            "long-context",
            "--budget-secs",
            "120",
            "--allow-kv-quality-loss",
            "--no-cache",
            "--resume",
            "--extended-thermal",
            "--json",
        ])
        .expect("bench flags");
        assert!(matches!(
            bench_cmd.command,
            Command::Bench(BenchArgs {
                goal: CliGoal::LongContext,
                budget_secs: Some(120),
                allow_kv_quality_loss: true,
                no_cache: true,
                resume: true,
                extended_thermal: true,
                json: true,
                ..
            })
        ));
    }

    #[test]
    fn recovery_exit_code_fails_on_corrupt_or_unrecovered_journal() {
        let corrupt = RecoveryReport {
            found_pending_entries: true,
            recovered: false,
            remaining_entries: 0,
            journal_error: Some("invalid JSON".to_owned()),
            ..Default::default()
        };
        assert_eq!(recovery_exit_code(&corrupt, false), ExitCode::FAILURE);
        assert_eq!(recovery_exit_code(&corrupt, true), ExitCode::FAILURE);

        let clean = RecoveryReport::default();
        assert_eq!(recovery_exit_code(&clean, false), ExitCode::SUCCESS);

        let skipped_active = RecoveryReport {
            found_pending_entries: true,
            recovered: false,
            skipped_active_pids: vec![4242],
            remaining_entries: 1,
            ..Default::default()
        };
        assert_eq!(
            recovery_exit_code(&skipped_active, false),
            ExitCode::SUCCESS
        );

        let failed_restore = RecoveryReport {
            found_pending_entries: true,
            recovered: false,
            remaining_entries: 1,
            ..Default::default()
        };
        assert_eq!(
            recovery_exit_code(&failed_restore, false),
            ExitCode::FAILURE
        );
    }

    fn test_hardware(power: PowerState) -> HardwareFingerprint {
        use speedia_core::hardware::{CpuInfo, HARDWARE_SCHEMA_V1, OsInfo, RamInfo};
        HardwareFingerprint {
            schema: HARDWARE_SCHEMA_V1.to_owned(),
            cpu: CpuInfo {
                model: Detected::known("CLI Test CPU".to_owned()),
                arch: "x86_64".to_owned(),
                physical_cores: Detected::known(6),
                logical_cores: Detected::known(12),
                instruction_sets: vec!["avx2".to_owned()],
            },
            ram: RamInfo {
                total_bytes: Detected::known(32 * 1024 * 1024 * 1024),
                available_bytes: Detected::known(24 * 1024 * 1024 * 1024),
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
            power: Detected::known(power),
        }
    }

    fn test_model(path: &str) -> ModelInfo {
        use speedia_core::gguf::{GgufMetadata, MODEL_SCHEMA_V1, QuantizationType};
        ModelInfo {
            schema: MODEL_SCHEMA_V1.to_owned(),
            path: path.to_owned(),
            file_size_bytes: 12 * 1024 * 1024 * 1024,
            fast_hash: "cli_test_fast_hash_1234".to_owned(),
            metadata: GgufMetadata {
                version: 3,
                tensor_count: 100,
                metadata_kv_count: 20,
                architecture: "gpt-oss".to_owned(),
                name: Some("gpt-oss-20b".to_owned()),
                size_label: Some("32x2.4B".to_owned()),
                general_type: Some("model".to_owned()),
                file_type: Some(15),
                quantization: QuantizationType::Q4KM,
                quantization_version: Some(2),
                n_layer: 24,
                n_embd: 2880,
                n_head: 64,
                n_head_kv: 8,
                key_length: Some(64),
                value_length: Some(64),
                context_length: 131072,
                sliding_window: Some(128),
                expert_count: Some(32),
                expert_used_count: Some(4),
                split_no: None,
                split_count: None,
            },
            split_files_found: None,
            split_files_missing: None,
        }
    }

    fn seed_bench_cache(
        paths: &SpeediaPaths,
        hw: &HardwareFingerprint,
        cached_model: &ModelInfo,
        identity: &BenchCacheIdentity,
        allow_kv_quality_loss: bool,
        gpu_layers: Option<u32>,
    ) {
        use speedia_core::tuner::{
            BenchCacheKey, BenchCacheStore, BenchMeasurement, TUNER_REPORT_SCHEMA_V2,
            generate_three_profiles,
        };

        let key = BenchCacheKey::build_full(
            cached_model,
            identity.engine_version.as_deref(),
            &identity.engine_backends,
            hw,
            allow_kv_quality_loss,
            Some(OptimizationGoal::Fast),
            None,
        );
        let mut fast_cfg = EngineConfig::new(cached_model.path.clone());
        fast_cfg.host = "127.0.0.1".to_owned();
        fast_cfg.port = 8080;
        fast_cfg.threads = Some(6);
        fast_cfg.gpu_layers = gpu_layers;
        fast_cfg.batch_size = Some(2048);
        fast_cfg.ubatch_size = Some(512);

        let meas = BenchMeasurement {
            pp_tokens_per_sec: 81.2,
            tg_tokens_per_sec: 13.7,
            pp_samples: vec![81.2],
            tg_samples: vec![13.7],
            repetitions: 3,
            n_prompt: 512,
            n_gen: 128,
            warmup_discarded: true,
            elapsed_ms: 1000,
            throttling_detected: false,
            build_number: Some(13091),
            build_commit: None,
            backends: None,
        };

        let profiles = generate_three_profiles(
            hw,
            cached_model,
            None,
            identity.engine_version.as_deref(),
            &fast_cfg,
            &meas,
            &[],
        );

        let report = TunerReport {
            schema: TUNER_REPORT_SCHEMA_V2.to_owned(),
            cache_key: key.clone(),
            cache_key_digest: key.digest(),
            from_cache: false,
            completed: true,
            budget_exhausted: false,
            steps_done: None,
            steps_total: None,
            saved_to_cache: true,
            selected_goal: OptimizationGoal::Fast,
            model_name: "gpt-oss-20b".to_owned(),
            quantization: cached_model.metadata.quantization.display_name(),
            engine_version: identity.engine_version.clone(),
            power_state: hw.power.as_option().copied(),
            extended_thermal_test: false,
            throttling_detected: false,
            elapsed_ms: 1000,
            defaults_config: None,
            defaults_pp_tps: None,
            defaults_tg_tps: None,
            baseline_config: fast_cfg.clone(),
            baseline_pp_tps: 80.0,
            baseline_tg_tps: 11.0,
            chosen_config: fast_cfg,
            chosen_pp_tps: 81.2,
            chosen_tg_tps: 13.7,
            tg_improvement_percent: 24.5,
            pp_improvement_percent: 1.5,
            tg_delta_vs_defaults_percent: None,
            pp_delta_vs_defaults_percent: None,
            tg_delta_vs_heuristic_percent: 24.5,
            pp_delta_vs_heuristic_percent: 1.5,
            defaults_were_already_best: false,
            heuristic_was_already_best: false,
            profiles,
            trials: Vec::new(),
            alternatives: Vec::new(),
            warnings: Vec::new(),
        };

        let mut cache = BenchCacheStore::new();
        cache.upsert(key, report);
        cache
            .save_to_path(&paths.bench_cache_path())
            .expect("save bench_cache.json");
    }

    #[test]
    fn resolve_profile_by_id_hydrates_from_cache_and_preserves_model_and_endpoint() {
        let root =
            std::env::temp_dir().join(format!("speedia_cli_hydrate_hit_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        paths.ensure_dirs().expect("ensure dirs");

        let hw = test_hardware(PowerState::Ac);
        let cached_model = test_model(r"C:\OldModels\gpt-oss-20b.gguf");
        let current_model = test_model(r"C:\Modelos\gpt-oss-20b.gguf");
        let identity = BenchCacheIdentity {
            engine_version: Some("1.1.1-dev (build 13091, commit 7c02357ab)".to_owned()),
            engine_backends: vec!["vulkan".to_owned()],
        };
        seed_bench_cache(&paths, &hw, &cached_model, &identity, false, Some(0));

        let store = ProfileStore::new();
        let ctx = CliProfileResolutionContext {
            paths: &paths,
            hardware: &hw,
            model: Some(&current_model),
            server_probe: None,
            cache_identity: &identity,
            host: "127.0.0.1",
            port: 9095,
        };

        let resolved_fast =
            resolve_profile_by_id(&store, "builtin:fast", &ctx).expect("resolve builtin:fast");
        assert_eq!(resolved_fast.source, CliProfileSource::Cache);
        assert_eq!(resolved_fast.profile.config.gpu_layers, Some(0));
        assert_eq!(resolved_fast.profile.config.model_path, current_model.path);
        assert_eq!(resolved_fast.profile.config.host, "127.0.0.1");
        assert_eq!(resolved_fast.profile.config.port, 9095);
        assert!(resolved_fast.profile.bench_result.is_some());

        let resolved_lc = resolve_profile_by_id(&store, "builtin:long_context", &ctx)
            .expect("resolve builtin:long_context");
        assert_eq!(resolved_lc.source, CliProfileSource::Cache);
        assert_eq!(resolved_lc.profile.config.gpu_layers, Some(0));
        assert_eq!(resolved_lc.profile.config.model_path, current_model.path);
        assert_eq!(resolved_lc.profile.config.port, 9095);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_profile_by_id_falls_back_to_heuristic_on_cache_mismatch() {
        let root =
            std::env::temp_dir().join(format!("speedia_cli_hydrate_miss_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        paths.ensure_dirs().expect("ensure dirs");

        let hw_ac = test_hardware(PowerState::Ac);
        let hw_battery = test_hardware(PowerState::Battery);
        let model = test_model(r"C:\Modelos\gpt-oss-20b.gguf");
        let cached_identity = BenchCacheIdentity {
            engine_version: Some("1.1.1-dev (build 13091)".to_owned()),
            engine_backends: vec!["vulkan".to_owned()],
        };
        seed_bench_cache(&paths, &hw_ac, &model, &cached_identity, false, Some(0));

        let store = ProfileStore::new();
        let expected_heuristic = speedia_core::profile::resolve_builtin_profiles(
            &hw_battery,
            Some(&model),
            None,
            "127.0.0.1",
            8090,
        );

        let ctx_power_miss = CliProfileResolutionContext {
            paths: &paths,
            hardware: &hw_battery,
            model: Some(&model),
            server_probe: None,
            cache_identity: &cached_identity,
            host: "127.0.0.1",
            port: 8090,
        };
        let resolved = resolve_profile_by_id(&store, "builtin:fast", &ctx_power_miss)
            .expect("fallback to heuristic on power mismatch");
        assert_eq!(resolved.source, CliProfileSource::Heuristic);
        assert!(resolved.profile.bench_result.is_none());
        assert_eq!(
            resolved.profile.config,
            expected_heuristic[0].profile.config
        );
        assert_eq!(resolved.profile.config.gpu_layers, None);

        let different_identity = BenchCacheIdentity {
            engine_version: Some("1.9.0 (build 99999)".to_owned()),
            engine_backends: vec!["vulkan".to_owned()],
        };
        let ctx_ver_miss = CliProfileResolutionContext {
            paths: &paths,
            hardware: &hw_ac,
            model: Some(&model),
            server_probe: None,
            cache_identity: &different_identity,
            host: "127.0.0.1",
            port: 8090,
        };
        let resolved_ver = resolve_profile_by_id(&store, "builtin:fast", &ctx_ver_miss)
            .expect("fallback to heuristic on version mismatch");
        assert_eq!(resolved_ver.source, CliProfileSource::Heuristic);
        assert!(resolved_ver.profile.bench_result.is_none());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cli_probe_context_uses_llama_bench_metadata_when_server_diverges() {
        let root =
            std::env::temp_dir().join(format!("speedia_cli_v04_divergence_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        paths.ensure_dirs().expect("ensure dirs");

        let bin_dir = root.join("bin");
        std::fs::create_dir_all(&bin_dir).expect("create bin dir");
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());

        let bench_name = if cfg!(target_os = "windows") {
            "llama-bench.exe"
        } else {
            "llama-bench"
        };
        let bench_bin = bin_dir.join(bench_name);
        let fake_bench_src = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("tests/fixtures/fake_llama_bench.rs");
        let bench_status = std::process::Command::new(&rustc)
            .arg(&fake_bench_src)
            .arg("-o")
            .arg(&bench_bin)
            .status()
            .expect("compile fake_llama_bench");
        assert!(bench_status.success(), "rustc failed on fake_llama_bench");

        let server_src = root.join("divergent_server.rs");
        std::fs::write(
            &server_src,
            r#"
fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--version") {
        println!("version: 99999 (divergent-srv)");
    } else if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("usage: llama-server [options]\n  -t, --threads N\n  -ngl, --gpu-layers N\n  -b, --batch-size N\n  -ub, --ubatch-size N");
    }
}
"#,
        )
        .expect("write divergent server");
        let server_bin = bin_dir.join(speedia_engine::server_exe_name());
        let server_status = std::process::Command::new(&rustc)
            .arg(&server_src)
            .arg("-o")
            .arg(&server_bin)
            .status()
            .expect("compile divergent server");
        assert!(server_status.success(), "rustc failed on divergent server");

        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("tests/fixtures/small_3b_q4_k_m.gguf");
        let model = read_model_info(&fixture).expect("read fixture model");
        let hw = test_hardware(PowerState::Ac);

        // Seed cache with llama-bench's metadata ("13091 (fakebench)" / ["Vulkan"]).
        let bench_identity = BenchCacheIdentity {
            engine_version: Some("13091 (fakebench)".to_owned()),
            engine_backends: vec!["Vulkan".to_owned()],
        };
        seed_bench_cache(&paths, &hw, &model, &bench_identity, false, Some(0));

        // Probe via CLI helper pointing at the divergent llama-server: must resolve llama-bench metadata.
        let probe_ctx = resolve_cli_engine_probe_context(&paths, Some(&server_bin));
        assert_eq!(
            probe_ctx
                .server_probe
                .as_ref()
                .and_then(|p| p.version.as_deref()),
            Some("99999 (divergent-srv)")
        );
        assert_eq!(
            probe_ctx.cache_identity.engine_version.as_deref(),
            Some("13091 (fakebench)")
        );

        let store = ProfileStore::new();
        let ctx = CliProfileResolutionContext {
            paths: &paths,
            hardware: &hw,
            model: Some(&model),
            server_probe: probe_ctx.server_probe.as_ref(),
            cache_identity: &probe_ctx.cache_identity,
            host: "127.0.0.1",
            port: 8088,
        };
        let resolved =
            resolve_profile_by_id(&store, "builtin:fast", &ctx).expect("resolve hydrated fast");
        assert_eq!(resolved.source, CliProfileSource::Cache);
        assert_eq!(resolved.profile.config.gpu_layers, Some(0));
        assert_eq!(resolved.profile.config.port, 8088);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn t02_profile_list_and_bench_report_surface_partial_cache_and_heuristic_notices() {
        use speedia_core::tuner::{
            BenchCacheKey, BenchCacheStore, BenchMeasurement, TUNER_REPORT_SCHEMA_V2,
            generate_three_profiles,
        };

        let root =
            std::env::temp_dir().join(format!("speedia_cli_t02_partial_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        paths.ensure_dirs().expect("ensure dirs");

        let hw = test_hardware(PowerState::Ac);
        let model = test_model(r"C:\Modelos\llama-3b.gguf");
        let identity = BenchCacheIdentity {
            engine_version: Some("13091".to_owned()),
            engine_backends: vec!["vulkan".to_owned()],
        };
        let ctx = CliProfileResolutionContext {
            paths: &paths,
            hardware: &hw,
            model: Some(&model),
            server_probe: None,
            cache_identity: &identity,
            host: "127.0.0.1",
            port: 8080,
        };

        // 1. No cache entry -> profile list explicitly notices heuristic without cache.
        let empty_res = resolve_cli_builtin_profiles(&ctx);
        assert!(empty_res.hydrated_goals.is_empty());
        assert!(empty_res.partial_cache.is_none());
        let empty_entries: Vec<CliResolvedProfileEntry> = empty_res
            .into_profiles_with_source()
            .into_iter()
            .map(|(resolved, source)| CliResolvedProfileEntry {
                resolved,
                source: source.into(),
            })
            .collect();
        let empty_out = format_profile_list_text("builtin:fast", &empty_entries, true, false, None);
        assert!(
            empty_out.contains("heuristic profile, no cached autotune"),
            "expected no-cache heuristic notice in profile list, got:\n{empty_out}"
        );

        // 2. Seed a partial cache entry (complete=false, 15 of 19 steps) -> profile list hydrates
        //    from it and shows the visible partial-cache warning with `bench --resume`.
        let key = BenchCacheKey::build_full(
            &model,
            identity.engine_version.as_deref(),
            &identity.engine_backends,
            &hw,
            false,
            Some(OptimizationGoal::Fast),
            None,
        );
        let mut fast_cfg = EngineConfig::new(&model.path);
        fast_cfg.threads = Some(5);
        fast_cfg.gpu_layers = Some(0);
        let meas = BenchMeasurement {
            pp_tokens_per_sec: 120.0,
            tg_tokens_per_sec: 20.4,
            pp_samples: vec![120.0],
            tg_samples: vec![20.4],
            repetitions: 3,
            n_prompt: 512,
            n_gen: 128,
            warmup_discarded: true,
            elapsed_ms: 600_000,
            throttling_detected: false,
            build_number: Some(13091),
            build_commit: None,
            backends: Some("vulkan".to_owned()),
        };
        let profiles =
            generate_three_profiles(&hw, &model, None, Some("13091"), &fast_cfg, &meas, &[]);
        let partial_report = TunerReport {
            schema: TUNER_REPORT_SCHEMA_V2.to_owned(),
            cache_key: key.clone(),
            cache_key_digest: key.digest(),
            from_cache: false,
            completed: false,
            budget_exhausted: true,
            steps_done: Some(15),
            steps_total: Some(19),
            saved_to_cache: true,
            selected_goal: OptimizationGoal::Fast,
            model_name: "Llama-3.2-3B".to_owned(),
            quantization: "Q4_K_M".to_owned(),
            engine_version: Some("13091".to_owned()),
            power_state: Some(PowerState::Ac),
            extended_thermal_test: false,
            throttling_detected: false,
            elapsed_ms: 600_000,
            defaults_config: None,
            defaults_pp_tps: None,
            defaults_tg_tps: None,
            baseline_config: fast_cfg.clone(),
            baseline_pp_tps: 120.0,
            baseline_tg_tps: 20.4,
            chosen_config: fast_cfg,
            chosen_pp_tps: 120.0,
            chosen_tg_tps: 20.4,
            tg_improvement_percent: 0.0,
            pp_improvement_percent: 0.0,
            tg_delta_vs_defaults_percent: None,
            pp_delta_vs_defaults_percent: None,
            tg_delta_vs_heuristic_percent: 0.0,
            pp_delta_vs_heuristic_percent: 0.0,
            defaults_were_already_best: false,
            heuristic_was_already_best: true,
            profiles,
            trials: Vec::new(),
            alternatives: Vec::new(),
            warnings: Vec::new(),
        };
        let mut cache = BenchCacheStore::new();
        assert!(cache.upsert(key, partial_report.clone()));
        cache
            .save_to_path(&paths.bench_cache_path())
            .expect("save partial cache");

        let partial_res = resolve_cli_builtin_profiles(&ctx);
        assert_eq!(
            partial_res.partial_cache,
            Some(PartialCacheNotice {
                steps_done: 15,
                steps_total: 19
            })
        );
        let partial_notice = partial_res.partial_cache.clone();
        let has_cached = !partial_res.hydrated_goals.is_empty();
        assert!(has_cached);
        let partial_entries: Vec<CliResolvedProfileEntry> = partial_res
            .into_profiles_with_source()
            .into_iter()
            .map(|(resolved, source)| CliResolvedProfileEntry {
                resolved,
                source: source.into(),
            })
            .collect();
        assert_eq!(partial_entries[0].resolved.profile.config.threads, Some(5));
        let partial_out = format_profile_list_text(
            "builtin:fast",
            &partial_entries,
            true,
            has_cached,
            partial_notice.as_ref(),
        );
        assert!(
            partial_out.contains("partial result (15 of 19 steps)")
                && partial_out.contains("bench --resume"),
            "expected partial cache warning in profile list, got:\n{partial_out}"
        );

        let report_out = format_tuner_report_text(&partial_report);
        assert!(
            report_out.contains("Cache: saved partial result (15 of 19 steps)")
                && report_out.contains("--resume"),
            "expected explicit partial cache status in bench report, got:\n{report_out}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn t04_cli_report_and_profile_list_label_measured_vs_estimated_lightweight() {
        let hw = HardwareFingerprint {
            schema: speedia_core::hardware::HARDWARE_SCHEMA_V1.to_owned(),
            cpu: speedia_core::hardware::CpuInfo {
                model: speedia_core::hardware::Detected::known("AMD Ryzen 5 7530U".to_owned()),
                arch: "x86_64".to_owned(),
                physical_cores: speedia_core::hardware::Detected::known(6),
                logical_cores: speedia_core::hardware::Detected::known(12),
                instruction_sets: vec!["avx2".to_owned()],
            },
            ram: speedia_core::hardware::RamInfo {
                total_bytes: speedia_core::hardware::Detected::known(32 * 1024 * 1024 * 1024),
                available_bytes: speedia_core::hardware::Detected::known(20 * 1024 * 1024 * 1024),
                speed_mts: speedia_core::hardware::Detected::known(3200),
                channels: speedia_core::hardware::Detected::known(2),
                memory_type: speedia_core::hardware::Detected::known("DDR4".to_owned()),
                module_count: speedia_core::hardware::Detected::known(2),
            },
            gpus: Vec::new(),
            gpu_detection_note: None,
            gpu_detection_note_code: None,
            os: speedia_core::hardware::OsInfo {
                family: "windows".to_owned(),
                name: speedia_core::hardware::Detected::known("Windows 11".to_owned()),
                version: speedia_core::hardware::Detected::known("26300".to_owned()),
            },
            power: speedia_core::hardware::Detected::known(PowerState::Ac),
        };
        let model = ModelInfo {
            schema: speedia_core::gguf::MODEL_SCHEMA_V1.to_owned(),
            path: "C:\\models\\llama-3.2-3b-q4_k_m.gguf".to_owned(),
            file_size_bytes: 2 * 1024 * 1024 * 1024,
            fast_hash: "t04hash".to_owned(),
            metadata: speedia_core::gguf::GgufMetadata {
                version: 3,
                tensor_count: 255,
                metadata_kv_count: 20,
                architecture: "llama".to_owned(),
                name: Some("Llama-3.2-3B".to_owned()),
                size_label: Some("3B".to_owned()),
                general_type: Some("model".to_owned()),
                file_type: Some(15),
                quantization: speedia_core::gguf::QuantizationType::Q4KM,
                quantization_version: Some(2),
                n_layer: 28,
                n_embd: 3072,
                n_head: 24,
                n_head_kv: 8,
                key_length: Some(128),
                value_length: Some(128),
                context_length: 131072,
                sliding_window: None,
                expert_count: None,
                expert_used_count: None,
                split_count: None,
                split_no: None,
            },
            split_files_found: None,
            split_files_missing: None,
        };
        let mut fast_cfg = suggest_config(
            &hw,
            Some(&model),
            OptimizationGoal::Fast,
            None,
            "127.0.0.1",
            8080,
        )
        .config;
        fast_cfg.threads = Some(6);
        fast_cfg.batch_size = Some(2048);
        fast_cfg.ubatch_size = Some(512);
        let fast_meas = speedia_core::tuner::BenchMeasurement {
            pp_tokens_per_sec: 126.5,
            tg_tokens_per_sec: 20.4,
            pp_samples: vec![126.5],
            tg_samples: vec![20.4],
            repetitions: 3,
            n_prompt: 512,
            n_gen: 128,
            warmup_discarded: true,
            elapsed_ms: 100,
            throttling_detected: false,
            build_number: Some(13091),
            build_commit: None,
            backends: Some("CPU".to_owned()),
        };

        let key = speedia_core::tuner::BenchCacheKey::build(&model, Some("13091"), &hw, false);
        let build_report = |profiles: Vec<speedia_core::tuner::TunedProfileEntry>| {
            speedia_core::tuner::TunerReport {
                schema: speedia_core::tuner::TUNER_REPORT_SCHEMA_V2.to_owned(),
                cache_key_digest: key.digest(),
                cache_key: key.clone(),
                from_cache: false,
                completed: true,
                budget_exhausted: false,
                steps_done: Some(10),
                steps_total: Some(10),
                saved_to_cache: true,
                selected_goal: OptimizationGoal::Fast,
                model_name: "Llama-3.2-3B".to_owned(),
                quantization: "Q4_K_M".to_owned(),
                engine_version: Some("13091".to_owned()),
                power_state: Some(PowerState::Ac),
                extended_thermal_test: false,
                throttling_detected: false,
                elapsed_ms: 5000,
                defaults_config: None,
                defaults_pp_tps: None,
                defaults_tg_tps: None,
                baseline_config: fast_cfg.clone(),
                baseline_pp_tps: 126.5,
                baseline_tg_tps: 20.4,
                chosen_config: fast_cfg.clone(),
                chosen_pp_tps: 126.5,
                chosen_tg_tps: 20.4,
                tg_improvement_percent: 0.0,
                pp_improvement_percent: 0.0,
                tg_delta_vs_defaults_percent: None,
                pp_delta_vs_defaults_percent: None,
                tg_delta_vs_heuristic_percent: 0.0,
                pp_delta_vs_heuristic_percent: 0.0,
                defaults_were_already_best: false,
                heuristic_was_already_best: true,
                profiles,
                trials: Vec::new(),
                alternatives: Vec::new(),
                warnings: Vec::new(),
            }
        };

        // 1. Unmeasured lightweight -> [estimated] in bench report and profile list
        let unmeasured_profiles = speedia_core::tuner::generate_three_profiles(
            &hw,
            &model,
            None,
            Some("13091"),
            &fast_cfg,
            &fast_meas,
            &[],
        );
        let light_cfg = unmeasured_profiles
            .iter()
            .find(|p| p.profile.goal == OptimizationGoal::Lightweight)
            .expect("light")
            .profile
            .config
            .clone();
        let unmeasured_report = build_report(unmeasured_profiles.clone());
        let unmeasured_report_text = format_tuner_report_text(&unmeasured_report);
        let light_line_est = unmeasured_report_text
            .lines()
            .find(|l| l.contains("[builtin:lightweight]"))
            .expect("lightweight line");
        assert!(
            light_line_est.contains("[estimated]"),
            "unmeasured lightweight must show [estimated]: {light_line_est}"
        );
        let fast_line = unmeasured_report_text
            .lines()
            .find(|l| l.contains("[builtin:fast]"))
            .expect("fast line");
        assert!(
            fast_line.contains("[measured]"),
            "measured fast must show [measured]: {fast_line}"
        );

        let list_entries_est: Vec<CliResolvedProfileEntry> = unmeasured_profiles
            .into_iter()
            .map(|p| CliResolvedProfileEntry {
                resolved: speedia_core::profile::ResolvedProfile {
                    profile: p.profile,
                    plan: Some(p.plan),
                    notes: Vec::new(),
                },
                source: CliProfileSource::Cache,
            })
            .collect();
        let list_text_est =
            format_profile_list_text("builtin:fast", &list_entries_est, true, true, None);
        let list_light_est = list_text_est
            .lines()
            .find(|l| l.contains("[builtin:lightweight]"))
            .expect("list lightweight line");
        assert!(
            list_light_est.contains("[estimated]"),
            "profile list must show [estimated] for unmeasured lightweight: {list_light_est}"
        );

        // 2. Directly measured lightweight -> [measured] in bench report and profile list
        let measured_trial = speedia_core::tuner::BenchTrial {
            step: TunerStep::UbatchSize,
            candidate_label: "Micro-batch size: -ub 256".to_owned(),
            config: light_cfg,
            measurement: Some(speedia_core::tuner::BenchMeasurement {
                pp_tokens_per_sec: 95.2,
                tg_tokens_per_sec: 17.8,
                ..fast_meas.clone()
            }),
            outcome: speedia_core::tuner::TrialOutcome::Accepted,
            tg_delta_percent: Some(0.0),
            pp_delta_percent: Some(0.0),
            note: None,
        };
        let measured_profiles = speedia_core::tuner::generate_three_profiles(
            &hw,
            &model,
            None,
            Some("13091"),
            &fast_cfg,
            &fast_meas,
            &[measured_trial],
        );
        let measured_report = build_report(measured_profiles.clone());
        let measured_report_text = format_tuner_report_text(&measured_report);
        let light_line_meas = measured_report_text
            .lines()
            .find(|l| l.contains("[builtin:lightweight]"))
            .expect("measured lightweight line");
        assert!(
            light_line_meas.contains("[measured]") && light_line_meas.contains("17.8 tok/s gen"),
            "directly measured lightweight must show [measured] with exact speed: {light_line_meas}"
        );

        let list_entries_meas: Vec<CliResolvedProfileEntry> = measured_profiles
            .into_iter()
            .map(|p| CliResolvedProfileEntry {
                resolved: speedia_core::profile::ResolvedProfile {
                    profile: p.profile,
                    plan: Some(p.plan),
                    notes: Vec::new(),
                },
                source: CliProfileSource::Cache,
            })
            .collect();
        let list_text_meas =
            format_profile_list_text("builtin:fast", &list_entries_meas, true, true, None);
        let list_light_meas = list_text_meas
            .lines()
            .find(|l| l.contains("[builtin:lightweight]"))
            .expect("list measured lightweight line");
        assert!(
            list_light_meas.contains("[measured]") && list_light_meas.contains("17.8 tok/s gen"),
            "profile list must show [measured] for directly measured lightweight: {list_light_meas}"
        );
    }

    #[test]
    fn t05_cli_outputs_never_contain_rust_option_debug_formatting() {
        let hw = HardwareFingerprint {
            schema: speedia_core::hardware::HARDWARE_SCHEMA_V1.to_owned(),
            cpu: speedia_core::hardware::CpuInfo {
                model: speedia_core::hardware::Detected::known("AMD Ryzen 5 7530U".to_owned()),
                arch: "x86_64".to_owned(),
                physical_cores: speedia_core::hardware::Detected::known(6),
                logical_cores: speedia_core::hardware::Detected::known(12),
                instruction_sets: vec!["avx2".to_owned()],
            },
            ram: speedia_core::hardware::RamInfo {
                total_bytes: speedia_core::hardware::Detected::known(32 * 1024 * 1024 * 1024),
                available_bytes: speedia_core::hardware::Detected::known(20 * 1024 * 1024 * 1024),
                speed_mts: speedia_core::hardware::Detected::known(3200),
                channels: speedia_core::hardware::Detected::known(2),
                memory_type: speedia_core::hardware::Detected::known("DDR4".to_owned()),
                module_count: speedia_core::hardware::Detected::known(2),
            },
            gpus: Vec::new(),
            gpu_detection_note: None,
            gpu_detection_note_code: None,
            os: speedia_core::hardware::OsInfo {
                family: "windows".to_owned(),
                name: speedia_core::hardware::Detected::known("Windows 11".to_owned()),
                version: speedia_core::hardware::Detected::known("26300".to_owned()),
            },
            power: speedia_core::hardware::Detected::known(PowerState::Ac),
        };
        let model = ModelInfo {
            schema: speedia_core::gguf::MODEL_SCHEMA_V1.to_owned(),
            path: "C:\\models\\llama-3.2-3b-q4_k_m.gguf".to_owned(),
            file_size_bytes: 2 * 1024 * 1024 * 1024,
            fast_hash: "t05hash".to_owned(),
            metadata: speedia_core::gguf::GgufMetadata {
                version: 3,
                tensor_count: 255,
                metadata_kv_count: 20,
                architecture: "llama".to_owned(),
                name: Some("Llama-3.2-3B".to_owned()),
                size_label: Some("3B".to_owned()),
                general_type: Some("model".to_owned()),
                file_type: Some(15),
                quantization: speedia_core::gguf::QuantizationType::Q4KM,
                quantization_version: Some(2),
                n_layer: 28,
                n_embd: 3072,
                n_head: 24,
                n_head_kv: 8,
                key_length: Some(128),
                value_length: Some(128),
                context_length: 131072,
                sliding_window: None,
                expert_count: None,
                expert_used_count: None,
                split_count: None,
                split_no: None,
            },
            split_files_found: None,
            split_files_missing: None,
        };

        let suggestion = suggest_config(
            &hw,
            Some(&model),
            OptimizationGoal::Fast,
            None,
            "127.0.0.1",
            8080,
        );
        let suggest_out = format_profile_suggest_text(&suggestion);
        assert!(
            !suggest_out.contains("Some(") && !suggest_out.contains("None"),
            "profile suggest output must not contain Rust Option debug formatting:\n{suggest_out}"
        );

        let mut fast_cfg = suggestion.config.clone();
        fast_cfg.threads = Some(6);
        fast_cfg.ctx_size = Some(8192);
        fast_cfg.gpu_layers = None;
        fast_cfg.batch_size = Some(2048);
        fast_cfg.ubatch_size = Some(512);
        let fast_meas = speedia_core::tuner::BenchMeasurement {
            pp_tokens_per_sec: 126.5,
            tg_tokens_per_sec: 20.4,
            pp_samples: vec![126.5],
            tg_samples: vec![20.4],
            repetitions: 3,
            n_prompt: 512,
            n_gen: 128,
            warmup_discarded: true,
            elapsed_ms: 100,
            throttling_detected: false,
            build_number: Some(13091),
            build_commit: None,
            backends: Some("CPU".to_owned()),
        };
        let profiles = speedia_core::tuner::generate_three_profiles(
            &hw,
            &model,
            None,
            Some("13091"),
            &fast_cfg,
            &fast_meas,
            &[],
        );

        let key = speedia_core::tuner::BenchCacheKey::build(&model, Some("13091"), &hw, false);
        let report = speedia_core::tuner::TunerReport {
            schema: speedia_core::tuner::TUNER_REPORT_SCHEMA_V2.to_owned(),
            cache_key_digest: key.digest(),
            cache_key: key,
            from_cache: false,
            completed: true,
            budget_exhausted: false,
            steps_done: Some(10),
            steps_total: Some(10),
            saved_to_cache: true,
            selected_goal: OptimizationGoal::Fast,
            model_name: "Llama-3.2-3B".to_owned(),
            quantization: "Q4_K_M".to_owned(),
            engine_version: Some("13091".to_owned()),
            power_state: Some(PowerState::Ac),
            extended_thermal_test: false,
            throttling_detected: false,
            elapsed_ms: 5000,
            defaults_config: None,
            defaults_pp_tps: None,
            defaults_tg_tps: None,
            baseline_config: fast_cfg.clone(),
            baseline_pp_tps: 126.5,
            baseline_tg_tps: 20.4,
            chosen_config: fast_cfg,
            chosen_pp_tps: 126.5,
            chosen_tg_tps: 20.4,
            tg_improvement_percent: 0.0,
            pp_improvement_percent: 0.0,
            tg_delta_vs_defaults_percent: None,
            pp_delta_vs_defaults_percent: None,
            tg_delta_vs_heuristic_percent: 0.0,
            pp_delta_vs_heuristic_percent: 0.0,
            defaults_were_already_best: false,
            heuristic_was_already_best: true,
            profiles: profiles.clone(),
            trials: Vec::new(),
            alternatives: Vec::new(),
            warnings: Vec::new(),
        };
        let bench_out = format_tuner_report_text(&report);
        assert!(
            !bench_out.contains("Some(") && !bench_out.contains("None"),
            "bench output must not contain Rust Option debug formatting:\n{bench_out}"
        );
        assert!(
            bench_out.contains("-t 6 -c 8192 -b 2048 -ub 512"),
            "bench output should format defined flags cleanly without None fields:\n{bench_out}"
        );

        let list_entries: Vec<CliResolvedProfileEntry> = profiles
            .into_iter()
            .map(|p| CliResolvedProfileEntry {
                resolved: speedia_core::profile::ResolvedProfile {
                    profile: p.profile,
                    plan: Some(p.plan),
                    notes: Vec::new(),
                },
                source: CliProfileSource::Cache,
            })
            .collect();
        let list_out = format_profile_list_text("builtin:fast", &list_entries, true, true, None);
        assert!(
            !list_out.contains("Some(") && !list_out.contains("None"),
            "profile list output must not contain Rust Option debug formatting:\n{list_out}"
        );
    }

    #[test]
    fn t06_cli_progress_formatter_skips_duplicate_lines_and_finishes_at_n_of_n() {
        let mut last = None;
        let sample_trial = speedia_core::tuner::BenchTrial {
            step: TunerStep::Threads,
            candidate_label: "Threads: -t 3".to_owned(),
            config: EngineConfig::new("m.gguf"),
            measurement: Some(speedia_core::tuner::BenchMeasurement {
                pp_tokens_per_sec: 126.4,
                tg_tokens_per_sec: 20.4,
                pp_samples: vec![126.4],
                tg_samples: vec![20.4],
                repetitions: 3,
                n_prompt: 512,
                n_gen: 128,
                warmup_discarded: true,
                elapsed_ms: 100,
                throttling_detected: false,
                build_number: Some(13091),
                build_commit: None,
                backends: Some("Vulkan".to_owned()),
            }),
            outcome: speedia_core::tuner::TrialOutcome::RejectedNoise,
            tg_delta_percent: Some(0.0),
            pp_delta_percent: Some(-0.1),
            note: None,
        };

        let pre_ev = speedia_core::tuner::TunerProgressEvent {
            phase: TunerStep::Threads,
            completed_trials: 1,
            estimated_total_trials: 10,
            percent: 10.0,
            elapsed_secs: 5,
            budget_secs: 600,
            current_candidate_label: "Threads: -t 3".to_owned(),
            baseline_tg: Some(20.4),
            best_tg: Some(20.4),
            best_pp: Some(126.5),
            last_trial: None,
            resumed_from_checkpoint: false,
            notice: None,
        };
        assert!(
            format_tuner_progress_line(&pre_ev, &mut last).is_none(),
            "pre-trial event without new result must not print a duplicate line"
        );

        let post_ev = speedia_core::tuner::TunerProgressEvent {
            completed_trials: 2,
            percent: 20.0,
            last_trial: Some(sample_trial),
            ..pre_ev.clone()
        };
        let line1 = format_tuner_progress_line(&post_ev, &mut last).expect("post-trial line");
        assert!(
            line1.contains("[2/10")
                && line1.contains("20.4 tok/s gen")
                && line1.contains("(noise)"),
            "post-trial line should include measured speed and outcome: {line1}"
        );
        assert!(
            format_tuner_progress_line(&post_ev, &mut last).is_none(),
            "identical consecutive line must be suppressed"
        );

        let final_gen = speedia_core::tuner::TunerProgressEvent {
            phase: TunerStep::GeneratingProfiles,
            completed_trials: 10,
            estimated_total_trials: 10,
            percent: 100.0,
            current_candidate_label: "Generating Fast, Long Context, and Lightweight profiles"
                .to_owned(),
            last_trial: None,
            ..pre_ev
        };
        let gen_line =
            format_tuner_progress_line(&final_gen, &mut last).expect("GeneratingProfiles line");
        assert!(
            gen_line.contains("[10/10 100%]"),
            "final progress line must reach N/N (100%): {gen_line}"
        );
    }

    #[test]
    fn t08_dry_run_suppresses_stale_journal_warning_and_replaces_pid_0() {
        let root = std::env::temp_dir().join(format!("speedia_cli_t08_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create temp dir");
        let journal_path = root.join("restore.json");

        // Seed a stale process priority entry in restore.json.
        let mut journal = speedia_core::restore::RestoreJournal::new();
        journal.push(speedia_core::restore::RestoreEntry {
            id: "stale-1".to_owned(),
            created_at_unix_ms: 1_700_000_000_000,
            owner_pid: 999_999,
            session_id: Some("sess-stale".to_owned()),
            engine_pid: Some(17048),
            engine_process_created_at_100ns: None,
            engine_image_name: None,
            action: speedia_core::restore::RestoreAction::ProcessPriority {
                pid: 17048,
                original_priority: ProcessPriority::Normal,
                target_priority: ProcessPriority::AboveNormal,
            },
        });
        journal
            .save_to_path(&journal_path)
            .expect("seed stale restore.json");

        let platform = Arc::new(speedia_platform::MockPlatform::windows_with_high_performance());
        let dry_guard = SystemGuard::new(journal_path.clone(), platform.clone(), true);

        // 1. In dry-run mode, do NOT trigger "previous unexpected shutdown" notice and do NOT alter restore.json.
        assert!(
            run_startup_recovery_if_applicable(&dry_guard, true).is_none(),
            "dry-run must not warn about previous unexpected shutdown when journal is unmodified"
        );
        let after_dry = speedia_core::restore::RestoreJournal::load_from_path(&journal_path)
            .expect("reload restore.json");
        assert_eq!(after_dry.entries.len(), 1);

        // 2. Dry-run output must replace 'PID 0' with 'the engine process'.
        let tuning = SystemTuningOptions {
            dry_run: true,
            process_priority: ProcessPriority::AboveNormal,
            ..SystemTuningOptions::default()
        };
        let dry_out = format_dry_run_safety_output(&dry_guard, &tuning);
        assert!(
            !dry_out.contains("PID 0"),
            "dry-run output must never mention 'PID 0':\n{dry_out}"
        );
        assert!(
            dry_out.contains("the engine process"),
            "dry-run output should refer to 'the engine process':\n{dry_out}"
        );

        // 3. In real (non-dry-run) mode, startup recovery STILL detects and cleans the stale entry.
        let real_guard = SystemGuard::new(journal_path, platform, false);
        let recovery = run_startup_recovery_if_applicable(&real_guard, false)
            .expect("real run must recover stale journal entry");
        assert!(recovery.found_pending_entries);
        assert!(recovery.recovered);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn e6_04_telemetry_text_labels_acpi_thermal_zone_without_cpu_or_gpu() {
        use speedia_core::telemetry::{HardwareTelemetrySample, TelemetryUnavailableCode};
        use speedia_engine::TelemetrySample;

        let mut hw = HardwareTelemetrySample::all_unavailable(
            "GPU temp unavailable",
            TelemetryUnavailableCode::GpuTemperatureUnavailable,
        );
        hw.system_temperature_celsius = Detected::known(63.4);
        hw.system_temperature_unavailable_code = None;
        hw.temperature_source = Some("windows_acpi_thermal_zone".to_owned());

        let sample = TelemetrySample {
            timestamp_unix_ms: 1_700_000_000_000,
            engine_status: EngineStatus::Stopped,
            engine_pid: None,
            system_cpu_percent: Detected::known(15.0),
            system_ram_used_bytes: Detected::known(8 * 1024 * 1024 * 1024),
            system_ram_total_bytes: Detected::known(32 * 1024 * 1024 * 1024),
            engine_cpu_percent: None,
            engine_ram_bytes: None,
            tokens_per_sec: Detected::unknown("stopped"),
            prompt_tokens_per_sec: Detected::unknown("stopped"),
            tokens_unavailable_code: Some(TelemetryUnavailableCode::EngineNotRunning),
            requests_processing: None,
            hardware: hw,
        };

        let text = format_telemetry_sample_text(&sample);
        let sensor_line = text
            .lines()
            .find(|line| line.contains("63.4 C"))
            .expect("expected thermal zone reading line");
        let label = sensor_line.split(':').next().unwrap_or("");
        assert_eq!(label, "System thermal zone temperature");
        assert!(
            !label.to_ascii_uppercase().contains("CPU")
                && !label.to_ascii_uppercase().contains("GPU"),
            "thermal zone sensor label must not contain CPU or GPU: '{label}'"
        );
        assert!(
            text.contains("not a dedicated CPU or GPU sensor"),
            "expected brief explanation under thermal zone reading:\n{text}"
        );

        // When unavailable, show unavailable with reason and omit live-reading note.
        let mut unavailable_sample = sample;
        unavailable_sample.hardware.system_temperature_celsius =
            Detected::unknown("no reliable thermal zone");
        unavailable_sample.hardware.temperature_source = None;
        let unavailable_text = format_telemetry_sample_text(&unavailable_sample);
        assert!(
            unavailable_text.contains(
                "System thermal zone temperature: unavailable (no reliable thermal zone)"
            ),
            "expected unavailable reason:\n{unavailable_text}"
        );
        assert!(
            !unavailable_text.contains("not a dedicated CPU or GPU sensor"),
            "live-reading note should not appear when sensor is unavailable:\n{unavailable_text}"
        );
    }

    #[test]
    fn stage8_cli_parses_ollama_run_and_probe_flags() {
        let parsed_run = Cli::try_parse_from([
            "speedia-cli",
            "run",
            "--engine",
            "ollama",
            "qwen2.5:3b",
            "--port",
            "11435",
            "--ctx",
            "8192",
            "--flash-attn",
            "on",
            "--kv-type",
            "q8-0",
            "--dry-run",
        ])
        .expect("parse ollama run args");
        match parsed_run.command {
            Command::Run(args) => {
                assert_eq!(args.engine, CliEngineKind::Ollama);
                assert_eq!(
                    args.model.as_deref().and_then(|p| p.to_str()),
                    Some("qwen2.5:3b")
                );
                assert_eq!(args.port, Some(11435));
                assert_eq!(args.ctx, Some(8192));
                assert!(args.dry_run);
            }
            other => panic!("expected Run command, got {other:?}"),
        }

        let parsed_probe = Cli::try_parse_from([
            "speedia-cli",
            "engine",
            "probe",
            "--engine",
            "ollama",
            "--json",
        ])
        .expect("parse ollama probe args");
        match parsed_probe.command {
            Command::Engine {
                action: EngineCommand::Probe { engine, json, .. },
            } => {
                assert_eq!(engine, CliEngineKind::Ollama);
                assert!(json);
            }
            other => panic!("expected Engine Probe command, got {other:?}"),
        }
    }
}
