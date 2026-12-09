use std::path::PathBuf;

use clap::{Parser, Subcommand};
use speedia_core::{APP_NAME, APP_VERSION};
use speedia_platform::current_platform;

#[derive(Debug, Parser)]
#[command(name = "speedia-cli", version, about = "SpeedIA development CLI")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Inspect application version and active platform adapter.
    Info,
    /// Detect host CPU, RAM, GPU, and power source (implemented in Stage 1).
    Detect,
    /// Estimate memory requirements for a GGUF model (implemented in Stage 1).
    Plan {
        /// Path to the local GGUF model file.
        model: PathBuf,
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

fn run_command(cli: Cli) {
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
        }
        Command::Detect => {
            println!(
                "Platform: {} (supported: {})",
                platform.name(),
                platform.is_supported()
            );
            println!("Hardware detection is scheduled for Stage 1.");
        }
        Command::Plan { model } => {
            println!(
                "Memory planning for '{}' is scheduled for Stage 1.",
                model.display()
            );
        }
        Command::Bench { model } => {
            println!(
                "Auto-tuning benchmark for '{}' is scheduled for Stage 5.",
                model.display()
            );
        }
        Command::Run { model } => {
            println!(
                "Engine launch for '{}' is scheduled for Stage 2.",
                model.display()
            );
        }
    }
}

fn main() {
    let cli = Cli::parse();
    run_command(cli);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_stage0_subcommands() {
        let info = Cli::try_parse_from(["speedia-cli", "info"]).expect("parse info");
        assert!(matches!(info.command, Command::Info));

        let detect = Cli::try_parse_from(["speedia-cli", "detect"]).expect("parse detect");
        assert!(matches!(detect.command, Command::Detect));

        let plan = Cli::try_parse_from(["speedia-cli", "plan", "model.gguf"]).expect("parse plan");
        assert!(matches!(plan.command, Command::Plan { .. }));

        let bench =
            Cli::try_parse_from(["speedia-cli", "bench", "model.gguf"]).expect("parse bench");
        assert!(matches!(bench.command, Command::Bench { .. }));

        let run = Cli::try_parse_from(["speedia-cli", "run", "model.gguf"]).expect("parse run");
        assert!(matches!(run.command, Command::Run { .. }));
    }
}
