use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};
use serde::Serialize;
use speedia_core::OptimizationGoal;
use speedia_core::engine_config::FlashAttnMode;
use speedia_core::gguf::ModelInfo;
use speedia_core::hardware::HardwareFingerprint;
use speedia_core::planner::{KvCacheType, KvValidationComparison, MemoryPlan};
use speedia_core::restore::ProcessPriority;
use speedia_engine::EngineBackend;

#[derive(Debug, Parser)]
#[command(name = "speedia-cli", version, about = "SpeedIA development CLI")]
pub(crate) struct Cli {
    #[command(subcommand)]
    pub(crate) command: Command,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum CliKvType {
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
pub(crate) enum CliFlashAttn {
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
pub(crate) enum CliBackend {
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
pub(crate) enum CliPriority {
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
pub(crate) enum CliGoal {
    Fast,
    #[value(alias = "long_context")]
    LongContext,
    Lightweight,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum CliEngineKind {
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
pub(crate) struct BenchArgs {
    /// Path to the local GGUF model file.
    pub(crate) model: PathBuf,
    /// Target optimization goal.
    #[arg(long, value_enum, default_value = "fast")]
    pub(crate) goal: CliGoal,
    /// Optional path to llama-bench binary, llama-server binary, or directory.
    #[arg(long)]
    pub(crate) bench_bin: Option<PathBuf>,
    /// Maximum optimization time budget in seconds (defaults to adaptive 600-1800s).
    #[arg(long)]
    pub(crate) budget_secs: Option<u64>,
    /// Allow testing q8_0 KV cache even when f16 already fits (may slightly reduce quality).
    #[arg(long)]
    pub(crate) allow_kv_quality_loss: bool,
    /// Ignore cached benchmark results and re-run all trials.
    #[arg(long)]
    pub(crate) no_cache: bool,
    /// Resume an interrupted optimization checkpoint when compatible.
    #[arg(long)]
    pub(crate) resume: bool,
    /// Use longer prompt/generation runs to expose thermal throttling.
    #[arg(long)]
    pub(crate) extended_thermal: bool,
    /// Override repetitions per trial after warmup.
    #[arg(long)]
    pub(crate) repetitions: Option<u32>,
    /// Override prompt tokens per run (-p).
    #[arg(long)]
    pub(crate) n_prompt: Option<u32>,
    /// Override generation tokens per run (-n).
    #[arg(long)]
    pub(crate) n_gen: Option<u32>,
    /// Import a shareable speedia.bench_report.v1 JSON file as an initial autotuner seed.
    #[arg(long)]
    pub(crate) from_report: Option<PathBuf>,
    /// Output machine-readable JSON.
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Debug, Subcommand)]
pub(crate) enum BenchReportCommand {
    /// Export a completed cached benchmark report as privacy-safe speedia.bench_report.v1 JSON.
    Export {
        /// Path to the local GGUF model file.
        model: PathBuf,
        /// Optional optimization goal to select from cache (fast, long_context, lightweight).
        #[arg(long, value_enum)]
        goal: Option<CliGoal>,
        /// Optional path to llama-bench or llama-server binary (or directory) for hardware/cache identity.
        #[arg(long)]
        bench_bin: Option<PathBuf>,
        /// Optional output .json file path (prints to stdout when omitted).
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Validate and summarize a speedia.bench_report.v1 JSON file.
    Inspect {
        /// Path to the .json benchmark report file.
        report: PathBuf,
        /// Output validated JSON instead of human-readable summary.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum ProfileCommand {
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
pub(crate) enum SystemCommand {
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
pub(crate) enum EngineCommand {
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
pub(crate) struct RunArgs {
    /// Local GGUF model path (required for llama-cpp) or Ollama model name/tag (optional for ollama).
    pub(crate) model: Option<PathBuf>,
    /// Inference engine backend to launch (llama-cpp or ollama).
    #[arg(long, value_enum, default_value = "llama-cpp")]
    pub(crate) engine: CliEngineKind,
    /// Path to llama-server or ollama binary (or containing directory).
    #[arg(long)]
    pub(crate) engine_bin: Option<PathBuf>,
    /// Optional profile ID or built-in shorthand (fast, long_context, lightweight).
    #[arg(long)]
    pub(crate) profile: Option<String>,
    /// Loopback host to bind (only 127.0.0.1 is allowed).
    #[arg(long)]
    pub(crate) host: Option<String>,
    /// Loopback TCP port.
    #[arg(long)]
    pub(crate) port: Option<u16>,
    /// Context size in tokens (-c).
    #[arg(long)]
    pub(crate) ctx: Option<u32>,
    /// Number of generation threads (-t).
    #[arg(long)]
    pub(crate) threads: Option<u32>,
    /// Number of GPU layers (-ngl).
    #[arg(long)]
    pub(crate) ngl: Option<u32>,
    /// Logical batch size (-b).
    #[arg(long)]
    pub(crate) batch: Option<u32>,
    /// Physical micro-batch size (-ub).
    #[arg(long)]
    pub(crate) ubatch: Option<u32>,
    /// Flash Attention mode (-fa).
    #[arg(long, value_enum)]
    pub(crate) flash_attn: Option<CliFlashAttn>,
    /// KV cache type for both K and V (--cache-type-k / --cache-type-v).
    #[arg(long, value_enum)]
    pub(crate) kv_type: Option<CliKvType>,
    /// Disable mmap (--no-mmap).
    #[arg(long)]
    pub(crate) no_mmap: bool,
    /// Lock model in RAM (--mlock).
    #[arg(long)]
    pub(crate) mlock: bool,
    /// Keep MoE experts on CPU (--cpu-moe).
    #[arg(long)]
    pub(crate) cpu_moe: bool,
    /// Number of MoE layers kept on CPU (--n-cpu-moe).
    #[arg(long)]
    pub(crate) n_cpu_moe: Option<u32>,
    /// Unload the model after N seconds of inactivity.
    #[arg(long)]
    pub(crate) idle_timeout: Option<u64>,
    /// Automatically restart llama-server on unexpected exit.
    #[arg(long)]
    pub(crate) auto_restart: bool,
    /// Maximum automatic restart attempts.
    #[arg(long, default_value_t = 2)]
    pub(crate) max_restarts: u32,
    /// Print the generated command and simulate system changes without starting llama-server.
    #[arg(long)]
    pub(crate) dry_run: bool,
    /// Do not switch the Windows power plan while the engine runs.
    #[arg(long)]
    pub(crate) no_power_plan: bool,
    /// Allow switching to High Performance power plan while running on battery (disabled by default).
    #[arg(long)]
    pub(crate) allow_power_plan_on_battery: bool,
    /// Scheduling priority applied to the running llama-server process (never realtime).
    #[arg(long, value_enum, default_value = "above-normal")]
    pub(crate) priority: CliPriority,
    /// Launch llama-server while simulating OS power-plan and priority changes in dry-run mode.
    #[arg(long)]
    pub(crate) system_dry_run: bool,
    /// Enable the opt-in local SpeedIA Router session bridge (overrides engine.json).
    #[arg(long, conflicts_with = "no_router_bridge")]
    pub(crate) router_bridge: bool,
    /// Disable the local SpeedIA Router session bridge for this run (overrides engine.json).
    #[arg(long, conflicts_with = "router_bridge")]
    pub(crate) no_router_bridge: bool,
}

#[derive(Debug, Subcommand)]
pub(crate) enum ModelsCommand {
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
pub(crate) enum Command {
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
    /// Export or inspect shareable speedia.bench_report.v1 benchmark reports.
    BenchReport {
        #[command(subcommand)]
        action: BenchReportCommand,
    },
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
pub(crate) struct PlanJsonOutput {
    pub(crate) hardware: HardwareFingerprint,
    pub(crate) model: ModelInfo,
    pub(crate) plan: MemoryPlan,
    pub(crate) kv_validation: Option<KvValidationComparison>,
}
