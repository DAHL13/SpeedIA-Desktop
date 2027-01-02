use std::fmt::Write as _;
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use speedia_core::bench_report::{
    BenchEngineKind, BenchPowerState, BenchReportV1, MAX_BENCH_REPORT_BYTES, current_utc_date,
};
use speedia_core::gguf::{ModelInfo, read_model_info};
use speedia_core::hardware::HardwareFingerprint;
use speedia_core::models::is_symlink_or_junction;
use speedia_core::tuner::{
    BenchCacheKey, BenchCacheStore, DEFAULT_TIME_BUDGET_SECS, MAX_TIME_BUDGET_SECS,
    MIN_TIME_BUDGET_SECS, TunerOptions, TunerOutcome, TunerReport, compute_hardware_hash,
};
use speedia_core::{
    APP_VERSION, OptimizationGoal, read_bounded_utf8_file, strip_unsafe_display_chars,
    write_atomic_user_file,
};
use speedia_engine::{
    BenchCacheIdentity, SpeediaPaths, run_autotune_with_engine, validate_local_path,
};

use crate::args::{BenchArgs, BenchReportCommand};
use crate::commands::profile::{resolve_cli_engine_probe_context, resolve_supported_flags};
use crate::format::{format_tuner_progress_line, print_tuner_report};
use crate::{gather_hardware_for_paths, load_cli_settings, resolve_cli_paths};

const MAX_SEED_LABEL_CHARS: usize = 64;

fn has_json_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
}

pub(crate) fn canonicalize_with_existing_ancestor(path: &Path) -> PathBuf {
    let mut existing = path.to_path_buf();
    let mut remainder = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            break;
        };
        remainder.push(name.to_os_string());
        if !existing.pop() {
            break;
        }
    }
    let mut resolved = std::fs::canonicalize(&existing).unwrap_or(existing);
    for seg in remainder.into_iter().rev() {
        resolved.push(seg);
    }
    resolved
}

pub(crate) fn validate_bench_report_export_path(
    paths: &SpeediaPaths,
    dest: &Path,
) -> Result<(), String> {
    validate_local_path(dest).map_err(|err| format!("Invalid export destination: {err}"))?;
    if dest.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(
            "Benchmark report export destination must not contain parent directory traversal ('..')."
                .to_owned(),
        );
    }
    if !has_json_extension(dest) {
        return Err("Benchmark report export destination must have a .json extension.".to_owned());
    }
    let dest_norm = canonicalize_with_existing_ancestor(dest);
    for internal_dir in [
        &paths.config_dir,
        &paths.cache_dir,
        &paths.logs_dir,
        &paths.engines_dir,
    ] {
        let dir_norm = canonicalize_with_existing_ancestor(internal_dir);
        if dest_norm == dir_norm || dest_norm.starts_with(&dir_norm) {
            return Err(
                "Refusing to export a benchmark report into SpeedIA's internal data directories."
                    .to_owned(),
            );
        }
    }
    Ok(())
}

pub(crate) fn load_and_parse_bench_report_file(path: &Path) -> Result<BenchReportV1, String> {
    validate_local_path(path).map_err(|err| format!("Invalid benchmark report path: {err}"))?;
    if !has_json_extension(path) {
        return Err("Benchmark report file must have a .json extension.".to_owned());
    }
    let meta = std::fs::symlink_metadata(path)
        .map_err(|err| format!("Cannot read benchmark report '{}': {err}", path.display()))?;
    if is_symlink_or_junction(&meta) {
        return Err(format!(
            "Refusing symlink or junction benchmark report '{}'.",
            path.display()
        ));
    }
    if !meta.is_file() {
        return Err(format!(
            "Benchmark report path '{}' is not a regular file.",
            path.display()
        ));
    }
    let raw = read_bounded_utf8_file(path, MAX_BENCH_REPORT_BYTES as u64)
        .map_err(|err| err.to_string())?;
    BenchReportV1::parse_json(&raw).map_err(|err| err.to_string())
}

pub(crate) fn derive_seed_label(report: &BenchReportV1) -> String {
    let raw = report
        .hardware
        .gpu_name
        .as_deref()
        .or(report.hardware.profile.cpu_model.as_deref())
        .unwrap_or(&report.model.name);
    let cleaned = strip_unsafe_display_chars(raw);
    let trimmed = cleaned.trim();
    let truncated: String = trimmed.chars().take(MAX_SEED_LABEL_CHARS).collect();
    let final_str = truncated.trim();
    if final_str.is_empty() {
        "community-report".to_owned()
    } else {
        final_str.to_owned()
    }
}

pub(crate) fn validate_bench_args_compatibility(args: &BenchArgs) -> Result<(), String> {
    if args.from_report.is_some() && args.resume {
        return Err(
            "Cannot combine --from-report with --resume; resumed checkpoints lock their original tuning options."
                .to_owned(),
        );
    }
    Ok(())
}

pub(crate) fn find_complete_cached_report_for_export(
    store: &BenchCacheStore,
    hardware: &HardwareFingerprint,
    model: &ModelInfo,
    identity: &BenchCacheIdentity,
    goal: Option<OptimizationGoal>,
) -> Result<TunerReport, String> {
    let mut matching_complete = Vec::new();
    let mut saw_partial = false;

    for allow_kv_quality_loss in [false, true] {
        let env_key = BenchCacheKey::build_full(
            model,
            identity.engine_version.as_deref(),
            &identity.engine_backends,
            hardware,
            allow_kv_quality_loss,
            None,
            None,
        );
        for entry in &store.entries {
            if !entry.key.matches_environment(&env_key) {
                continue;
            }
            if entry.complete && entry.report.completed && !entry.report.budget_exhausted {
                matching_complete.push(entry);
            } else {
                saw_partial = true;
            }
        }
        if !matching_complete.is_empty() {
            break;
        }
    }

    if matching_complete.is_empty() {
        return if saw_partial {
            Err(
                "Cached benchmark report for this model is incomplete. Run 'speedia-cli bench <model.gguf> --resume' to finish before exporting."
                    .to_owned(),
            )
        } else {
            Err(
                "No completed benchmark report found in cache for this model and current hardware/power state. Run 'speedia-cli bench <model.gguf>' first."
                    .to_owned(),
            )
        };
    }

    if let Some(target_goal) = goal
        && let Some(best_goal) = matching_complete
            .iter()
            .filter(|e| e.report.selected_goal == target_goal || e.key.goal == Some(target_goal))
            .max_by_key(|e| e.created_at_unix_ms)
    {
        return Ok(best_goal.report.clone());
    }

    matching_complete
        .into_iter()
        .max_by_key(|e| e.created_at_unix_ms)
        .map(|e| e.report.clone())
        .ok_or_else(|| {
            "No completed benchmark report found in cache for this model and current hardware/power state. Run 'speedia-cli bench <model.gguf>' first."
                .to_owned()
        })
}

pub(crate) fn format_bench_report_summary(report: &BenchReportV1) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Schema: {} (v{}) | SpeedIA v{} | Date (UTC): {}",
        report.schema, report.schema_version, report.speedia_version, report.created_at_utc
    );
    let power = match report.hardware.power_state {
        BenchPowerState::Ac => "ac",
        BenchPowerState::Battery => "battery",
        BenchPowerState::Unknown => "unknown",
    };
    let cpu = report
        .hardware
        .profile
        .cpu_model
        .as_deref()
        .unwrap_or("unknown");
    let gpu = report.hardware.gpu_name.as_deref().unwrap_or("none");
    let gpu_backend = report.hardware.gpu_backend.as_deref().unwrap_or("none");
    let _ = writeln!(
        out,
        "Hardware: {cpu} | RAM {:.1} GiB | GPU: {gpu} ({gpu_backend}) | OS: {} ({}) | Power: {power}",
        report.hardware.profile.ram_gb, report.hardware.os_family, report.hardware.cpu_arch
    );
    let moe_tag = if report.model.is_moe {
        match (report.model.expert_count, report.model.expert_used_count) {
            (Some(total), Some(used)) => format!(" | MoE {used}/{total}"),
            (Some(total), None) => format!(" | MoE {total} experts"),
            _ => " | MoE".to_owned(),
        }
    } else {
        String::new()
    };
    let _ = writeln!(
        out,
        "Model: {} | Arch: {} | Quant: {} | Size: {:.2} GiB{moe_tag}",
        report.model.name,
        report.model.architecture,
        report.model.quantization,
        report.model.file_size_bytes as f64 / (1024.0 * 1024.0 * 1024.0)
    );
    let engine_kind = match report.engine.kind {
        BenchEngineKind::LlamaCpp => "llama_cpp",
    };
    let _ = writeln!(
        out,
        "Engine: {engine_kind} {} | Backends: {}",
        report.engine.version,
        if report.engine.backends.is_empty() {
            "unknown".to_owned()
        } else {
            report.engine.backends.join(", ")
        }
    );
    let _ = writeln!(
        out,
        "Workload: {:?} | {} | Completed: {} | Throttling: {}",
        report.workload.goal,
        report.workload.workload_signature,
        report.workload.completed,
        report.workload.throttling_detected
    );
    if let (Some(def_tg), Some(def_pp)) = (
        report.results.defaults_tg_tps,
        report.results.defaults_pp_tps,
    ) {
        let tg_delta = report
            .results
            .tg_delta_vs_defaults_percent
            .map_or_else(|| "n/a".to_owned(), |d| format!("{d:+.2}%"));
        let pp_delta = report
            .results
            .pp_delta_vs_defaults_percent
            .map_or_else(|| "n/a".to_owned(), |d| format!("{d:+.2}%"));
        let _ = writeln!(
            out,
            "Results: defaults tg={def_tg:.2} pp={def_pp:.2} | heuristic tg={:.2} pp={:.2} | chosen tg={:.2} ({tg_delta}) pp={:.2} ({pp_delta}) tok/s",
            report.results.heuristic_tg_tps,
            report.results.heuristic_pp_tps,
            report.results.chosen_tg_tps,
            report.results.chosen_pp_tps
        );
    } else {
        let _ = writeln!(
            out,
            "Results: defaults n/a | heuristic tg={:.2} pp={:.2} | chosen tg={:.2} pp={:.2} tok/s",
            report.results.heuristic_tg_tps,
            report.results.heuristic_pp_tps,
            report.results.chosen_tg_tps,
            report.results.chosen_pp_tps
        );
    }
    let cfg = &report.winning_config;
    let opt_u32 = |v: Option<u32>| v.map_or_else(|| "auto".to_owned(), |n| n.to_string());
    let fa = cfg
        .flash_attn
        .map_or("auto", |m| m.llama_flag_value())
        .to_owned();
    let ctk = cfg
        .cache_type_k
        .map_or("f16", |m| m.llama_flag_value())
        .to_owned();
    let ctv = cfg
        .cache_type_v
        .map_or("f16", |m| m.llama_flag_value())
        .to_owned();
    let _ = writeln!(
        out,
        "Winning config: threads={} gpuLayers={} ctxSize={} batchSize={} ubatchSize={} flashAttn={fa} cacheK={ctk} cacheV={ctv} noMmap={} mlock={} noOpOffload={} cpuMoe={} nCpuMoe={}",
        opt_u32(cfg.threads),
        opt_u32(cfg.gpu_layers),
        opt_u32(cfg.ctx_size),
        opt_u32(cfg.batch_size),
        opt_u32(cfg.ubatch_size),
        cfg.no_mmap,
        cfg.mlock,
        cfg.no_op_offload,
        cfg.cpu_moe,
        opt_u32(cfg.n_cpu_moe)
    );
    out
}

pub(crate) fn handle_bench_report_command(action: BenchReportCommand) -> ExitCode {
    match action {
        BenchReportCommand::Export {
            model,
            goal,
            bench_bin,
            out,
        } => {
            let Ok(paths) = resolve_cli_paths() else {
                return ExitCode::FAILURE;
            };
            if let Some(ref dest) = out
                && let Err(err) = validate_bench_report_export_path(&paths, dest)
            {
                eprintln!("Export failed: {err}");
                return ExitCode::FAILURE;
            }
            let model_info = match read_model_info(&model) {
                Ok(m) => m,
                Err(err) => {
                    eprintln!("Error reading model '{}': {err}", model.display());
                    return ExitCode::FAILURE;
                }
            };
            let hardware = gather_hardware_for_paths(&paths, bench_bin.as_deref());
            let probe_ctx = resolve_cli_engine_probe_context(&paths, bench_bin.as_deref());
            let (store, warn) = BenchCacheStore::load_or_quarantine(&paths.bench_cache_path());
            if let Some(msg) = warn {
                eprintln!("Warning: {msg}");
            }
            let tuner_report = match find_complete_cached_report_for_export(
                &store,
                &hardware,
                &model_info,
                &probe_ctx.cache_identity,
                goal.map(Into::into),
            ) {
                Ok(r) => r,
                Err(err) => {
                    eprintln!("Export failed: {err}");
                    return ExitCode::FAILURE;
                }
            };
            let bench_report = match BenchReportV1::from_tuner_report(
                &tuner_report,
                &hardware,
                &model_info,
                APP_VERSION,
                &current_utc_date(),
            ) {
                Ok(r) => r,
                Err(err) => {
                    eprintln!("Export failed: {err}");
                    return ExitCode::FAILURE;
                }
            };
            let json = match bench_report.to_json_pretty() {
                Ok(j) => j,
                Err(err) => {
                    eprintln!("Failed to serialize benchmark report: {err}");
                    return ExitCode::FAILURE;
                }
            };
            if let Some(dest) = out {
                if let Err(err) = write_atomic_user_file(&dest, json.as_bytes()) {
                    eprintln!("Failed to write '{}': {err}", dest.display());
                    return ExitCode::FAILURE;
                }
                println!("Exported speedia.bench_report.v1 to '{}'.", dest.display());
            } else {
                println!("{json}");
            }
            ExitCode::SUCCESS
        }
        BenchReportCommand::Inspect { report, json } => {
            let parsed = match load_and_parse_bench_report_file(&report) {
                Ok(r) => r,
                Err(err) => {
                    eprintln!("Invalid benchmark report '{}': {err}", report.display());
                    return ExitCode::FAILURE;
                }
            };
            if json {
                match parsed.to_json_pretty() {
                    Ok(out) => println!("{out}"),
                    Err(err) => {
                        eprintln!("Failed to serialize benchmark report: {err}");
                        return ExitCode::FAILURE;
                    }
                }
            } else {
                print!("{}", format_bench_report_summary(&parsed));
            }
            ExitCode::SUCCESS
        }
    }
}

pub(crate) fn handle_bench_command(args: BenchArgs) -> ExitCode {
    if let Err(err) = validate_bench_args_compatibility(&args) {
        eprintln!("Error: {err}");
        return ExitCode::FAILURE;
    }

    let imported_report = if let Some(ref report_path) = args.from_report {
        match load_and_parse_bench_report_file(report_path) {
            Ok(r) => Some(r),
            Err(err) => {
                eprintln!(
                    "Invalid benchmark report '{}': {err}",
                    report_path.display()
                );
                return ExitCode::FAILURE;
            }
        }
    } else {
        None
    };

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

    let (seed_config, seed_label) = if let Some(ref imported) = imported_report {
        let model_matches = model
            .fast_hash
            .eq_ignore_ascii_case(&imported.model.model_fast_hash);
        let hw_matches =
            compute_hardware_hash(&hardware).eq_ignore_ascii_case(&imported.hardware.hardware_hash);
        if !args.json {
            let model_status = if model_matches {
                "exact model_fast_hash match"
            } else {
                "different model (fast hash differs)"
            };
            let hw_status = if hw_matches {
                "same hardware fingerprint"
            } else {
                "different hardware"
            };
            println!(
                "Loaded community seed '{}' ({model_status}, {hw_status}). llama-bench will verify it locally.",
                derive_seed_label(imported)
            );
        }
        (
            Some(imported.winning_config.clone()),
            Some(derive_seed_label(imported)),
        )
    } else {
        (None, None)
    };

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
        seed_config,
        seed_label,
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
