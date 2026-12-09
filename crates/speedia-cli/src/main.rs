use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use clap::{Args, Parser, Subcommand, ValueEnum};
use serde::Serialize;
use speedia_core::engine_config::{EngineConfig, FlashAttnMode, format_command_line};
use speedia_core::gguf::{ModelInfo, read_model_info};
use speedia_core::hardware::{Detected, GpuKind, HardwareFingerprint, PowerState};
use speedia_core::planner::{
    FitStatus, KvCacheType, KvValidationComparison, MemoryPlan, PlanRequest, compare_kv_estimate,
    parse_llama_kv_cache_log, plan_memory,
};
use speedia_core::restore::{ProcessPriority, SystemTuningOptions};
use speedia_core::{APP_NAME, APP_VERSION};
use speedia_engine::{
    AutoRestartConfig, DEFAULT_HOST, DEFAULT_PORT, EngineBackend, EngineManager, EngineStatus,
    LifecycleOptions, SpeediaPaths, TargetArch, TargetOs, accept_installed_engine,
    discover_engines, discover_llama_binary, download_and_install_asset,
    fetch_llama_release_catalog, load_settings, probe_engine_devices, probe_fit_capability,
    probe_llama_server, resolve_active_server_binary, select_asset_for_backend,
};
use speedia_platform::{RecoveryReport, SystemGuard, current_platform, detect_hardware};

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
    /// Download, verify (HTTPS, size, SHA-256), and extract a llama.cpp release.
    Download {
        /// Compute backend to download.
        #[arg(long, value_enum, default_value = "cpu")]
        backend: CliBackend,
        /// Explicitly accept execution of the downloaded binary.
        #[arg(long)]
        accept: bool,
    },
    /// Mark a previously downloaded managed engine ID as accepted for execution.
    Accept {
        /// Managed engine ID (e.g., managed:b13090-vulkan).
        id: String,
    },
    /// Probe version, supported flags (--help), and devices of a llama-server binary.
    Probe {
        /// Optional path to llama-server binary or directory.
        #[arg(long)]
        engine_bin: Option<PathBuf>,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Args)]
struct RunArgs {
    /// Path to the local GGUF model file.
    model: PathBuf,
    /// Path to llama-server binary or directory.
    #[arg(long)]
    engine_bin: Option<PathBuf>,
    /// Loopback host to bind (127.0.0.1, localhost, or ::1).
    #[arg(long, default_value = DEFAULT_HOST)]
    host: String,
    /// Loopback TCP port.
    #[arg(long, default_value_t = DEFAULT_PORT)]
    port: u16,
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
    /// Scheduling priority applied to the running llama-server process (never realtime).
    #[arg(long, value_enum, default_value = "above-normal")]
    priority: CliPriority,
    /// Launch llama-server while simulating OS power-plan and priority changes in dry-run mode.
    #[arg(long)]
    system_dry_run: bool,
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
    /// Benchmark engine configurations on a model (implemented in Stage 5).
    Bench {
        /// Path to the local GGUF model file.
        model: PathBuf,
    },
    /// Launch llama-server with a model on loopback and manage its lifecycle.
    Run(RunArgs),
    /// Inspect or recover reversible OS integration state (power plans and restore.json).
    System {
        #[command(subcommand)]
        action: SystemCommand,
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
        Command::Engine { action } => handle_engine_command(action),
        Command::Bench { model } => {
            println!(
                "Auto-tuning benchmark for '{}' is scheduled for Stage 5.",
                model.display()
            );
            ExitCode::SUCCESS
        }
        Command::Run(args) => handle_run_command(args),
        Command::System { action } => handle_system_command(action),
    }
}

fn handle_system_command(action: SystemCommand) -> ExitCode {
    let paths = SpeediaPaths::resolve();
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
                println!("Restore journal: {}", snap.journal_path.display());
                println!(
                    "Pending journal entries: {}",
                    snap.pending_journal_entries.len()
                );
                for entry in &snap.pending_journal_entries {
                    println!("  - [{}] {:?}", entry.id, entry.action);
                }
            }
            ExitCode::SUCCESS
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
            if report.remaining_entries > 0 && !dry_run && report.skipped_active_pids.is_empty() {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            }
        }
    }
}

fn print_recovery_report(report: &RecoveryReport) {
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
    let paths = SpeediaPaths::resolve();
    match action {
        EngineCommand::List { json } => {
            let settings = load_settings(&paths).unwrap_or_default();
            let engines = discover_engines(&paths, &settings);
            if json {
                match serde_json::to_string_pretty(&engines) {
                    Ok(out) => println!("{out}"),
                    Err(err) => {
                        eprintln!("Failed to serialize engines: {err}");
                        return ExitCode::FAILURE;
                    }
                }
            } else if engines.is_empty() {
                println!("No llama-server binaries discovered.");
                println!(
                    "Run `speedia-cli engine releases` and `speedia-cli engine download --backend vulkan --accept` to install one."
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
                                opt.sha256.as_deref().unwrap_or("none")
                            );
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
        EngineCommand::Download { backend, accept } => {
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
            match download_and_install_asset(&paths, option, accept) {
                Ok(entry) => {
                    println!(
                        "Installed '{}' -> {}",
                        entry.id,
                        entry.binary_path.display()
                    );
                    println!("SHA-256 verified: {}", entry.sha256);
                    if !entry.accepted_by_user {
                        println!(
                            "Note: binary is NOT accepted for execution yet. Run `speedia-cli engine accept {}` to allow running it.",
                            entry.id
                        );
                    }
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
                    "Accepted managed engine '{}' ({}).",
                    entry.id,
                    entry.binary_path.display()
                );
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("Failed to accept engine '{id}': {err}");
                ExitCode::FAILURE
            }
        },
        EngineCommand::Probe { engine_bin, json } => {
            let binary = match resolve_active_server_binary(&paths, engine_bin.as_deref()) {
                Ok(bin) => bin,
                Err(err) => {
                    eprintln!("Could not locate engine binary: {err}");
                    return ExitCode::FAILURE;
                }
            };
            match probe_llama_server(&binary) {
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

fn handle_run_command(args: RunArgs) -> ExitCode {
    let paths = SpeediaPaths::resolve();
    let binary = match resolve_active_server_binary(&paths, args.engine_bin.as_deref()) {
        Ok(bin) => bin,
        Err(err) => {
            eprintln!("Cannot launch engine: {err}");
            return ExitCode::FAILURE;
        }
    };

    let kv = args.kv_type.map(KvCacheType::from);
    let mut config = EngineConfig::new(args.model.to_string_lossy().into_owned());
    config.host = args.host;
    config.port = args.port;
    config.ctx_size = args.ctx;
    config.threads = args.threads;
    config.gpu_layers = args.ngl;
    config.batch_size = args.batch;
    config.ubatch_size = args.ubatch;
    config.flash_attn = args.flash_attn.map(FlashAttnMode::from);
    config.cache_type_k = kv;
    config.cache_type_v = kv;
    config.no_mmap = args.no_mmap;
    config.mlock = args.mlock;
    config.cpu_moe = args.cpu_moe;
    config.n_cpu_moe = args.n_cpu_moe;

    let tuning = SystemTuningOptions {
        switch_power_plan: !args.no_power_plan,
        process_priority: args.priority.into(),
        dry_run: args.dry_run || args.system_dry_run,
    };
    let guard = Arc::new(SystemGuard::new(
        paths.restore_journal_path(),
        Arc::from(current_platform()),
        tuning.dry_run,
    ));

    let recovery = guard.recover_on_startup();
    if recovery.found_pending_entries {
        eprintln!(
            "Notice: detected pending restore journal entries from a previous unexpected shutdown."
        );
        print_recovery_report(&recovery);
    }

    let manager = EngineManager::with_system_guard(paths, Arc::clone(&guard));
    let preview = match manager.preview_command(&binary, &config) {
        Ok(res) => res,
        Err(err) => {
            eprintln!("Invalid command configuration: {err}");
            return ExitCode::FAILURE;
        }
    };

    println!("Command: {}", format_command_line(&preview.args));
    for omitted in &preview.omitted_flags {
        eprintln!(
            "Warning: omitted unsupported flag '{}' ({}): {}",
            omitted.flag, omitted.param, omitted.reason
        );
    }

    if args.dry_run {
        let sim_apply = guard.apply_for_engine(0, &tuning);
        for rec in &sim_apply.dry_run_records {
            println!("{}", rec.description);
        }
        for w in &sim_apply.warnings {
            println!("Safety note ({:?}): {}", w.code, w.message);
        }
        let sim_restore = guard.restore_all();
        for rec in &sim_restore.dry_run_records {
            println!("{}", rec.description);
        }
        return ExitCode::SUCCESS;
    }

    let options = LifecycleOptions {
        idle_timeout_secs: args.idle_timeout,
        auto_restart: AutoRestartConfig {
            enabled: args.auto_restart,
            max_attempts: args.max_restarts,
            backoff_ms: 500,
        },
        startup_timeout_secs: 120,
        system_tuning: tuning,
    };

    if let Err(err) = manager.start(&binary, config, options) {
        eprintln!("Failed to start engine: {err}");
        return ExitCode::FAILURE;
    }

    let ctrl_c_pressed = Arc::new(AtomicBool::new(false));
    let ctrl_c_flag = Arc::clone(&ctrl_c_pressed);
    std::thread::spawn(move || {
        if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            let _ = rt.block_on(tokio::signal::ctrl_c());
            ctrl_c_flag.store(true, Ordering::SeqCst);
        }
    });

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

        let eng_dl = Cli::try_parse_from([
            "speedia-cli",
            "engine",
            "download",
            "--backend",
            "vulkan",
            "--accept",
        ])
        .expect("engine download");
        assert!(matches!(
            eng_dl.command,
            Command::Engine {
                action: EngineCommand::Download {
                    backend: CliBackend::Vulkan,
                    accept: true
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
    }
}
