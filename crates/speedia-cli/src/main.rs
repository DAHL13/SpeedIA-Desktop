mod args;
mod commands;
mod format;
#[cfg(test)]
mod tests;

use std::path::Path;
use std::process::ExitCode;

use clap::Parser;
use speedia_core::gguf::read_model_info;
use speedia_core::hardware::HardwareFingerprint;
use speedia_core::planner::{
    PlanRequest, compare_kv_estimate, parse_llama_kv_cache_log, plan_memory,
};
use speedia_core::profile::ProfileStore;
use speedia_core::{APP_NAME, APP_VERSION};
use speedia_engine::{
    ApprovedEngineBinary, SpeediaPaths, discover_llama_binary_for_paths,
    load_settings_or_quarantine, probe_engine_devices_approved, probe_fit_capability_approved,
    resolve_active_server_binary,
};
use speedia_platform::{current_platform, detect_hardware};

use crate::args::{Cli, Command, PlanJsonOutput};
use crate::commands::bench::{handle_bench_command, handle_bench_report_command};
use crate::commands::engine::handle_engine_command;
use crate::commands::info::{
    handle_catalog_command, handle_hw_profile_command, handle_telemetry_command,
};
use crate::commands::models::handle_models_command;
use crate::commands::profile::handle_profile_command;
use crate::commands::run::handle_run_command;
use crate::commands::system::handle_system_command;
use crate::format::{print_hardware, print_plan};

pub(crate) fn resolve_cli_paths() -> Result<SpeediaPaths, ExitCode> {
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

pub(crate) fn gather_hardware_for_paths(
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

pub(crate) fn gather_hardware(engine_bin: Option<&Path>) -> HardwareFingerprint {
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
        Command::BenchReport { action } => handle_bench_report_command(action),
        Command::Run(args) => handle_run_command(args),
        Command::System { action } => handle_system_command(action),
        Command::Profile { action } => handle_profile_command(action),
        Command::Models { action } => handle_models_command(action),
        Command::Telemetry { json } => handle_telemetry_command(json),
        Command::Catalog { markdown, json } => handle_catalog_command(markdown, json),
        Command::HwProfile { write } => handle_hw_profile_command(write),
    }
}

pub(crate) fn load_cli_settings(paths: &SpeediaPaths) -> speedia_engine::EngineSettings {
    let (settings, warning) = load_settings_or_quarantine(paths);
    if let Some(msg) = warning {
        eprintln!("Warning: {msg}");
    }
    settings
}

pub(crate) fn load_cli_profiles(paths: &SpeediaPaths) -> ProfileStore {
    let (store, warning) = ProfileStore::load_or_quarantine(&paths.profiles_path());
    if let Some((_, msg)) = warning {
        eprintln!("Warning: {msg}");
    }
    store
}

fn main() -> ExitCode {
    run_command(Cli::parse())
}
