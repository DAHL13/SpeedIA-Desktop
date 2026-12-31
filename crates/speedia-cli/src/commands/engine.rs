use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use serde::Serialize;
use speedia_engine::{
    DEFAULT_HOST, DEFAULT_OLLAMA_PORT, EngineBackend, OllamaModelInfo, SpeediaPaths, TargetArch,
    TargetOs, accept_installed_engine, discover_engines, discover_local_ollama_models,
    discover_ollama_binary, download_and_install_asset, fetch_llama_release_catalog,
    fetch_ollama_models, ollama_exe_name, probe_llama_server_for_paths, probe_ollama_binary,
    resolve_active_server_binary, select_asset_for_backend,
};

use crate::args::{CliEngineKind, EngineCommand};
use crate::format::fmt_bytes;
use crate::{load_cli_settings, resolve_cli_paths};

pub(crate) fn handle_engine_command(action: EngineCommand) -> ExitCode {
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
pub(crate) struct OllamaProbeJsonOutput {
    pub(crate) binary_path: PathBuf,
    pub(crate) version: Option<String>,
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) server_running: bool,
    pub(crate) models: Vec<OllamaModelInfo>,
}

pub(crate) fn handle_ollama_probe_command(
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
