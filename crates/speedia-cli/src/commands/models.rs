use std::process::ExitCode;
use std::sync::atomic::AtomicBool;

use speedia_core::models::{
    ModelArchitectureKind, ModelPerformance, ModelScanCacheStore, ModelScanOptions,
    MultipartStatus, scan_model_folders,
};
use speedia_core::tuner::BenchCacheStore;
use speedia_engine::{
    load_settings_or_quarantine, probe_llama_server_for_paths, resolve_active_server_binary,
    resolve_bench_cache_identity,
};

use crate::args::ModelsCommand;
use crate::format::fmt_bytes;
use crate::{gather_hardware_for_paths, resolve_cli_paths};

pub(crate) fn handle_models_command(action: ModelsCommand) -> ExitCode {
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
