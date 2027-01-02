use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use speedia_core::gguf::read_model_info;
use speedia_core::tuner::{
    DEFAULT_TIME_BUDGET_SECS, MAX_TIME_BUDGET_SECS, MIN_TIME_BUDGET_SECS, TunerOptions,
    TunerOutcome,
};
use speedia_engine::run_autotune_with_engine;

use crate::args::BenchArgs;
use crate::commands::profile::resolve_supported_flags;
use crate::format::{format_tuner_progress_line, print_tuner_report};
use crate::{gather_hardware_for_paths, load_cli_settings, resolve_cli_paths};

pub(crate) fn handle_bench_command(args: BenchArgs) -> ExitCode {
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
        seed_config: None,
        seed_label: None,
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
