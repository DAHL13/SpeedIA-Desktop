use std::process::ExitCode;
use std::sync::Arc;

use speedia_engine::{EngineManager, TelemetrySampler};
use speedia_platform::{SystemGuard, current_platform};

use crate::format::format_telemetry_sample_text;
use crate::{gather_hardware, resolve_cli_paths};

pub(crate) fn handle_hw_profile_command(write: bool) -> ExitCode {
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

pub(crate) fn handle_catalog_command(markdown: bool, json: bool) -> ExitCode {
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

pub(crate) fn handle_telemetry_command(json: bool) -> ExitCode {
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
