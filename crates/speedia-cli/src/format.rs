use speedia_core::engine_config::{EngineConfig, FlashAttnMode};
use speedia_core::gguf::ModelInfo;
use speedia_core::hardware::{Detected, GpuKind, HardwareFingerprint, PowerState};
use speedia_core::heuristics::HeuristicResult;
use speedia_core::planner::{FitStatus, KvCacheType, KvValidationComparison, MemoryPlan};
use speedia_core::restore::SystemTuningOptions;
use speedia_core::tuner::{TunerReport, TunerStep};
use speedia_engine::PartialCacheNotice;
use speedia_platform::SystemGuard;

use crate::commands::profile::{CliProfileSource, CliResolvedProfileEntry};

pub(crate) fn format_telemetry_sample_text(sample: &speedia_engine::TelemetrySample) -> String {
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

pub(crate) fn format_dry_run_safety_output(
    guard: &SystemGuard,
    tuning: &SystemTuningOptions,
) -> String {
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

pub(crate) fn print_hardware(hw: &HardwareFingerprint) {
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

pub(crate) fn print_plan(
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

pub(crate) fn fmt_detected<T: std::fmt::Display>(val: &Detected<T>) -> String {
    match val {
        Detected::Known { value } => value.to_string(),
        Detected::Unknown { reason } => format!("Unknown ({reason})"),
    }
}

pub(crate) fn fmt_detected_unit<T: std::fmt::Display>(val: &Detected<T>, unit: &str) -> String {
    match val {
        Detected::Known { value } => format!("{value} {unit}"),
        Detected::Unknown { reason } => format!("Unknown ({reason})"),
    }
}

pub(crate) fn fmt_detected_bytes(val: &Detected<u64>) -> String {
    match val {
        Detected::Known { value } => fmt_bytes(*value),
        Detected::Unknown { reason } => format!("Unknown ({reason})"),
    }
}

pub(crate) fn fmt_bytes(bytes: u64) -> String {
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

pub(crate) fn format_tuner_progress_line(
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

pub(crate) fn format_profile_flags_summary(cfg: &EngineConfig) -> String {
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

pub(crate) fn format_profile_suggest_text(result: &HeuristicResult) -> String {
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

pub(crate) fn format_profile_list_text(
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

pub(crate) fn format_tuner_report_text(report: &TunerReport) -> String {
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

pub(crate) fn print_tuner_report(report: &TunerReport) {
    print!("{}", format_tuner_report_text(report));
}
