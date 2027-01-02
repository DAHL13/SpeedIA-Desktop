use std::path::PathBuf;
use std::sync::Arc;

use clap::Parser;
use speedia_core::OptimizationGoal;
use speedia_core::engine_config::EngineConfig;
use speedia_core::gguf::ModelInfo;
use speedia_core::hardware::{Detected, HardwareFingerprint, PowerState};
use speedia_core::heuristics::suggest_config;
use speedia_core::profile::ProfileStore;
use speedia_core::restore::{ProcessPriority, SystemTuningOptions};
use speedia_core::tuner::{TunerReport, TunerStep};
use speedia_engine::{BenchCacheIdentity, EngineStatus, PartialCacheNotice, SpeediaPaths};
use speedia_platform::{RecoveryReport, SystemGuard};

use crate::args::*;
use crate::commands::profile::*;
use crate::commands::system::*;
use crate::format::*;
use crate::*;

#[test]
fn parses_all_stage1_subcommands_and_flags() {
    let info = Cli::try_parse_from(["speedia-cli", "info"]).expect("parse info");
    assert!(matches!(info.command, Command::Info));

    let detect = Cli::try_parse_from(["speedia-cli", "detect", "--json"]).expect("parse detect");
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

    let bench = Cli::try_parse_from(["speedia-cli", "bench", "model.gguf"]).expect("parse bench");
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

    let eng_dl = Cli::try_parse_from(["speedia-cli", "engine", "download", "--backend", "vulkan"])
        .expect("engine download");
    assert!(matches!(
        eng_dl.command,
        Command::Engine {
            action: EngineCommand::Download {
                backend: CliBackend::Vulkan,
            }
        }
    ));

    let sys_status =
        Cli::try_parse_from(["speedia-cli", "system", "status", "--json"]).expect("system status");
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

    let prof_list =
        Cli::try_parse_from(["speedia-cli", "profile", "list", "--json"]).expect("profile list");
    assert!(matches!(
        prof_list.command,
        Command::Profile {
            action: ProfileCommand::List { json: true, .. }
        }
    ));

    let prof_suggest = Cli::try_parse_from([
        "speedia-cli",
        "profile",
        "suggest",
        "model.gguf",
        "--goal",
        "long-context",
        "--json",
    ])
    .expect("profile suggest");
    assert!(matches!(
        prof_suggest.command,
        Command::Profile {
            action: ProfileCommand::Suggest {
                goal: CliGoal::LongContext,
                json: true,
                ..
            }
        }
    ));

    let prof_use = Cli::try_parse_from(["speedia-cli", "profile", "use", "builtin:fast"])
        .expect("profile use");
    assert!(matches!(
        prof_use.command,
        Command::Profile {
            action: ProfileCommand::Use { .. }
        }
    ));

    let prof_export = Cli::try_parse_from([
        "speedia-cli",
        "profile",
        "export",
        "builtin:fast",
        "out.json",
    ])
    .expect("profile export");
    assert!(matches!(
        prof_export.command,
        Command::Profile {
            action: ProfileCommand::Export { .. }
        }
    ));

    let prof_import = Cli::try_parse_from(["speedia-cli", "profile", "import", "in.json"])
        .expect("profile import");
    assert!(matches!(
        prof_import.command,
        Command::Profile {
            action: ProfileCommand::Import { .. }
        }
    ));

    let run_profile = Cli::try_parse_from([
        "speedia-cli",
        "run",
        "model.gguf",
        "--profile",
        "builtin:lightweight",
        "--dry-run",
    ])
    .expect("run --profile");
    assert!(matches!(
        run_profile.command,
        Command::Run(RunArgs {
            profile: Some(_),
            dry_run: true,
            ..
        })
    ));

    let bench_cmd = Cli::try_parse_from([
        "speedia-cli",
        "bench",
        "model.gguf",
        "--goal",
        "long-context",
        "--budget-secs",
        "120",
        "--allow-kv-quality-loss",
        "--no-cache",
        "--resume",
        "--extended-thermal",
        "--json",
    ])
    .expect("bench flags");
    assert!(matches!(
        bench_cmd.command,
        Command::Bench(BenchArgs {
            goal: CliGoal::LongContext,
            budget_secs: Some(120),
            allow_kv_quality_loss: true,
            no_cache: true,
            resume: true,
            extended_thermal: true,
            json: true,
            ..
        })
    ));
}

#[test]
fn recovery_exit_code_fails_on_corrupt_or_unrecovered_journal() {
    let corrupt = RecoveryReport {
        found_pending_entries: true,
        recovered: false,
        remaining_entries: 0,
        journal_error: Some("invalid JSON".to_owned()),
        ..Default::default()
    };
    assert_eq!(recovery_exit_code(&corrupt, false), ExitCode::FAILURE);
    assert_eq!(recovery_exit_code(&corrupt, true), ExitCode::FAILURE);

    let clean = RecoveryReport::default();
    assert_eq!(recovery_exit_code(&clean, false), ExitCode::SUCCESS);

    let skipped_active = RecoveryReport {
        found_pending_entries: true,
        recovered: false,
        skipped_active_pids: vec![4242],
        remaining_entries: 1,
        ..Default::default()
    };
    assert_eq!(
        recovery_exit_code(&skipped_active, false),
        ExitCode::SUCCESS
    );

    let failed_restore = RecoveryReport {
        found_pending_entries: true,
        recovered: false,
        remaining_entries: 1,
        ..Default::default()
    };
    assert_eq!(
        recovery_exit_code(&failed_restore, false),
        ExitCode::FAILURE
    );
}

fn test_hardware(power: PowerState) -> HardwareFingerprint {
    use speedia_core::hardware::{CpuInfo, HARDWARE_SCHEMA_V1, OsInfo, RamInfo};
    HardwareFingerprint {
        schema: HARDWARE_SCHEMA_V1.to_owned(),
        cpu: CpuInfo {
            model: Detected::known("CLI Test CPU".to_owned()),
            arch: "x86_64".to_owned(),
            physical_cores: Detected::known(6),
            logical_cores: Detected::known(12),
            instruction_sets: vec!["avx2".to_owned()],
        },
        ram: RamInfo {
            total_bytes: Detected::known(32 * 1024 * 1024 * 1024),
            available_bytes: Detected::known(24 * 1024 * 1024 * 1024),
            speed_mts: Detected::known(3200),
            channels: Detected::known(2),
            memory_type: Detected::known("DDR4".to_owned()),
            module_count: Detected::known(2),
        },
        gpus: Vec::new(),
        gpu_detection_note: None,
        gpu_detection_note_code: None,
        os: OsInfo {
            family: "windows".to_owned(),
            name: Detected::known("Windows 11".to_owned()),
            version: Detected::known("26300".to_owned()),
        },
        power: Detected::known(power),
    }
}

fn test_model(path: &str) -> ModelInfo {
    use speedia_core::gguf::{GgufMetadata, MODEL_SCHEMA_V1, QuantizationType};
    ModelInfo {
        schema: MODEL_SCHEMA_V1.to_owned(),
        path: path.to_owned(),
        file_size_bytes: 12 * 1024 * 1024 * 1024,
        fast_hash: "cli_test_fast_hash_1234".to_owned(),
        metadata: GgufMetadata {
            version: 3,
            tensor_count: 100,
            metadata_kv_count: 20,
            architecture: "gpt-oss".to_owned(),
            name: Some("gpt-oss-20b".to_owned()),
            size_label: Some("32x2.4B".to_owned()),
            general_type: Some("model".to_owned()),
            file_type: Some(15),
            quantization: QuantizationType::Q4KM,
            quantization_version: Some(2),
            n_layer: 24,
            n_embd: 2880,
            n_head: 64,
            n_head_kv: 8,
            key_length: Some(64),
            value_length: Some(64),
            context_length: 131072,
            sliding_window: Some(128),
            expert_count: Some(32),
            expert_used_count: Some(4),
            split_no: None,
            split_count: None,
        },
        split_files_found: None,
        split_files_missing: None,
    }
}

fn seed_bench_cache(
    paths: &SpeediaPaths,
    hw: &HardwareFingerprint,
    cached_model: &ModelInfo,
    identity: &BenchCacheIdentity,
    allow_kv_quality_loss: bool,
    gpu_layers: Option<u32>,
) {
    use speedia_core::tuner::{
        BenchCacheKey, BenchCacheStore, BenchMeasurement, TUNER_REPORT_SCHEMA_V2,
        generate_three_profiles,
    };

    let key = BenchCacheKey::build_full(
        cached_model,
        identity.engine_version.as_deref(),
        &identity.engine_backends,
        hw,
        allow_kv_quality_loss,
        Some(OptimizationGoal::Fast),
        None,
    );
    let mut fast_cfg = EngineConfig::new(cached_model.path.clone());
    fast_cfg.host = "127.0.0.1".to_owned();
    fast_cfg.port = 8080;
    fast_cfg.threads = Some(6);
    fast_cfg.gpu_layers = gpu_layers;
    fast_cfg.batch_size = Some(2048);
    fast_cfg.ubatch_size = Some(512);

    let meas = BenchMeasurement {
        pp_tokens_per_sec: 81.2,
        tg_tokens_per_sec: 13.7,
        pp_samples: vec![81.2],
        tg_samples: vec![13.7],
        repetitions: 3,
        n_prompt: 512,
        n_gen: 128,
        warmup_discarded: true,
        elapsed_ms: 1000,
        throttling_detected: false,
        build_number: Some(13091),
        build_commit: None,
        backends: None,
    };

    let profiles = generate_three_profiles(
        hw,
        cached_model,
        None,
        identity.engine_version.as_deref(),
        &fast_cfg,
        &meas,
        &[],
    );

    let report = TunerReport {
        schema: TUNER_REPORT_SCHEMA_V2.to_owned(),
        cache_key: key.clone(),
        cache_key_digest: key.digest(),
        from_cache: false,
        completed: true,
        budget_exhausted: false,
        steps_done: None,
        steps_total: None,
        saved_to_cache: true,
        selected_goal: OptimizationGoal::Fast,
        model_name: "gpt-oss-20b".to_owned(),
        quantization: cached_model.metadata.quantization.display_name(),
        engine_version: identity.engine_version.clone(),
        power_state: hw.power.as_option().copied(),
        extended_thermal_test: false,
        throttling_detected: false,
        elapsed_ms: 1000,
        defaults_config: None,
        defaults_pp_tps: None,
        defaults_tg_tps: None,
        baseline_config: fast_cfg.clone(),
        baseline_pp_tps: 80.0,
        baseline_tg_tps: 11.0,
        chosen_config: fast_cfg,
        chosen_pp_tps: 81.2,
        chosen_tg_tps: 13.7,
        tg_improvement_percent: 24.5,
        pp_improvement_percent: 1.5,
        tg_delta_vs_defaults_percent: None,
        pp_delta_vs_defaults_percent: None,
        tg_delta_vs_heuristic_percent: 24.5,
        pp_delta_vs_heuristic_percent: 1.5,
        defaults_were_already_best: false,
        heuristic_was_already_best: false,
        profiles,
        trials: Vec::new(),
        alternatives: Vec::new(),
        warnings: Vec::new(),
    };

    let mut cache = BenchCacheStore::new();
    cache.upsert(key, report);
    cache
        .save_to_path(&paths.bench_cache_path())
        .expect("save bench_cache.json");
}

#[test]
fn resolve_profile_by_id_hydrates_from_cache_and_preserves_model_and_endpoint() {
    let root = std::env::temp_dir().join(format!("speedia_cli_hydrate_hit_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root);
    paths.ensure_dirs().expect("ensure dirs");

    let hw = test_hardware(PowerState::Ac);
    let cached_model = test_model(r"C:\OldModels\gpt-oss-20b.gguf");
    let current_model = test_model(r"C:\Modelos\gpt-oss-20b.gguf");
    let identity = BenchCacheIdentity {
        engine_version: Some("1.1.1-dev (build 13091, commit 7c02357ab)".to_owned()),
        engine_backends: vec!["vulkan".to_owned()],
    };
    seed_bench_cache(&paths, &hw, &cached_model, &identity, false, Some(0));

    let store = ProfileStore::new();
    let ctx = CliProfileResolutionContext {
        paths: &paths,
        hardware: &hw,
        model: Some(&current_model),
        server_probe: None,
        cache_identity: &identity,
        host: "127.0.0.1",
        port: 9095,
    };

    let resolved_fast =
        resolve_profile_by_id(&store, "builtin:fast", &ctx).expect("resolve builtin:fast");
    assert_eq!(resolved_fast.source, CliProfileSource::Cache);
    assert_eq!(resolved_fast.profile.config.gpu_layers, Some(0));
    assert_eq!(resolved_fast.profile.config.model_path, current_model.path);
    assert_eq!(resolved_fast.profile.config.host, "127.0.0.1");
    assert_eq!(resolved_fast.profile.config.port, 9095);
    assert!(resolved_fast.profile.bench_result.is_some());

    let resolved_lc = resolve_profile_by_id(&store, "builtin:long_context", &ctx)
        .expect("resolve builtin:long_context");
    assert_eq!(resolved_lc.source, CliProfileSource::Cache);
    assert_eq!(resolved_lc.profile.config.gpu_layers, Some(0));
    assert_eq!(resolved_lc.profile.config.model_path, current_model.path);
    assert_eq!(resolved_lc.profile.config.port, 9095);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn resolve_profile_by_id_falls_back_to_heuristic_on_cache_mismatch() {
    let root =
        std::env::temp_dir().join(format!("speedia_cli_hydrate_miss_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root);
    paths.ensure_dirs().expect("ensure dirs");

    let hw_ac = test_hardware(PowerState::Ac);
    let hw_battery = test_hardware(PowerState::Battery);
    let model = test_model(r"C:\Modelos\gpt-oss-20b.gguf");
    let cached_identity = BenchCacheIdentity {
        engine_version: Some("1.1.1-dev (build 13091)".to_owned()),
        engine_backends: vec!["vulkan".to_owned()],
    };
    seed_bench_cache(&paths, &hw_ac, &model, &cached_identity, false, Some(0));

    let store = ProfileStore::new();
    let expected_heuristic = speedia_core::profile::resolve_builtin_profiles(
        &hw_battery,
        Some(&model),
        None,
        "127.0.0.1",
        8090,
    );

    let ctx_power_miss = CliProfileResolutionContext {
        paths: &paths,
        hardware: &hw_battery,
        model: Some(&model),
        server_probe: None,
        cache_identity: &cached_identity,
        host: "127.0.0.1",
        port: 8090,
    };
    let resolved = resolve_profile_by_id(&store, "builtin:fast", &ctx_power_miss)
        .expect("fallback to heuristic on power mismatch");
    assert_eq!(resolved.source, CliProfileSource::Heuristic);
    assert!(resolved.profile.bench_result.is_none());
    assert_eq!(
        resolved.profile.config,
        expected_heuristic[0].profile.config
    );
    assert_eq!(resolved.profile.config.gpu_layers, None);

    let different_identity = BenchCacheIdentity {
        engine_version: Some("1.9.0 (build 99999)".to_owned()),
        engine_backends: vec!["vulkan".to_owned()],
    };
    let ctx_ver_miss = CliProfileResolutionContext {
        paths: &paths,
        hardware: &hw_ac,
        model: Some(&model),
        server_probe: None,
        cache_identity: &different_identity,
        host: "127.0.0.1",
        port: 8090,
    };
    let resolved_ver = resolve_profile_by_id(&store, "builtin:fast", &ctx_ver_miss)
        .expect("fallback to heuristic on version mismatch");
    assert_eq!(resolved_ver.source, CliProfileSource::Heuristic);
    assert!(resolved_ver.profile.bench_result.is_none());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn cli_probe_context_uses_llama_bench_metadata_when_server_diverges() {
    let root =
        std::env::temp_dir().join(format!("speedia_cli_v04_divergence_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root);
    paths.ensure_dirs().expect("ensure dirs");

    let bin_dir = root.join("bin");
    std::fs::create_dir_all(&bin_dir).expect("create bin dir");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());

    let bench_name = if cfg!(target_os = "windows") {
        "llama-bench.exe"
    } else {
        "llama-bench"
    };
    let bench_bin = bin_dir.join(bench_name);
    let fake_bench_src = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("tests/fixtures/fake_llama_bench.rs");
    let bench_status = std::process::Command::new(&rustc)
        .arg(&fake_bench_src)
        .arg("-o")
        .arg(&bench_bin)
        .status()
        .expect("compile fake_llama_bench");
    assert!(bench_status.success(), "rustc failed on fake_llama_bench");

    let server_src = root.join("divergent_server.rs");
    std::fs::write(
        &server_src,
        r#"
fn main() {
let args: Vec<String> = std::env::args().collect();
if args.iter().any(|a| a == "--version") {
    println!("version: 99999 (divergent-srv)");
} else if args.iter().any(|a| a == "--help" || a == "-h") {
    println!("usage: llama-server [options]\n  -t, --threads N\n  -ngl, --gpu-layers N\n  -b, --batch-size N\n  -ub, --ubatch-size N");
}
}
"#,
    )
    .expect("write divergent server");
    let server_bin = bin_dir.join(speedia_engine::server_exe_name());
    let server_status = std::process::Command::new(&rustc)
        .arg(&server_src)
        .arg("-o")
        .arg(&server_bin)
        .status()
        .expect("compile divergent server");
    assert!(server_status.success(), "rustc failed on divergent server");

    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("tests/fixtures/small_3b_q4_k_m.gguf");
    let model = read_model_info(&fixture).expect("read fixture model");
    let hw = test_hardware(PowerState::Ac);

    // Seed cache with llama-bench's metadata ("13091 (fakebench)" / ["Vulkan"]).
    let bench_identity = BenchCacheIdentity {
        engine_version: Some("13091 (fakebench)".to_owned()),
        engine_backends: vec!["Vulkan".to_owned()],
    };
    seed_bench_cache(&paths, &hw, &model, &bench_identity, false, Some(0));

    // Probe via CLI helper pointing at the divergent llama-server: must resolve llama-bench metadata.
    let probe_ctx = resolve_cli_engine_probe_context(&paths, Some(&server_bin));
    assert_eq!(
        probe_ctx
            .server_probe
            .as_ref()
            .and_then(|p| p.version.as_deref()),
        Some("99999 (divergent-srv)")
    );
    assert_eq!(
        probe_ctx.cache_identity.engine_version.as_deref(),
        Some("13091 (fakebench)")
    );

    let store = ProfileStore::new();
    let ctx = CliProfileResolutionContext {
        paths: &paths,
        hardware: &hw,
        model: Some(&model),
        server_probe: probe_ctx.server_probe.as_ref(),
        cache_identity: &probe_ctx.cache_identity,
        host: "127.0.0.1",
        port: 8088,
    };
    let resolved =
        resolve_profile_by_id(&store, "builtin:fast", &ctx).expect("resolve hydrated fast");
    assert_eq!(resolved.source, CliProfileSource::Cache);
    assert_eq!(resolved.profile.config.gpu_layers, Some(0));
    assert_eq!(resolved.profile.config.port, 8088);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn t02_profile_list_and_bench_report_surface_partial_cache_and_heuristic_notices() {
    use speedia_core::tuner::{
        BenchCacheKey, BenchCacheStore, BenchMeasurement, TUNER_REPORT_SCHEMA_V2,
        generate_three_profiles,
    };

    let root = std::env::temp_dir().join(format!("speedia_cli_t02_partial_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root);
    paths.ensure_dirs().expect("ensure dirs");

    let hw = test_hardware(PowerState::Ac);
    let model = test_model(r"C:\Modelos\llama-3b.gguf");
    let identity = BenchCacheIdentity {
        engine_version: Some("13091".to_owned()),
        engine_backends: vec!["vulkan".to_owned()],
    };
    let ctx = CliProfileResolutionContext {
        paths: &paths,
        hardware: &hw,
        model: Some(&model),
        server_probe: None,
        cache_identity: &identity,
        host: "127.0.0.1",
        port: 8080,
    };

    // 1. No cache entry -> profile list explicitly notices heuristic without cache.
    let empty_res = resolve_cli_builtin_profiles(&ctx);
    assert!(empty_res.hydrated_goals.is_empty());
    assert!(empty_res.partial_cache.is_none());
    let empty_entries: Vec<CliResolvedProfileEntry> = empty_res
        .into_profiles_with_source()
        .into_iter()
        .map(|(resolved, source)| CliResolvedProfileEntry {
            resolved,
            source: source.into(),
        })
        .collect();
    let empty_out = format_profile_list_text("builtin:fast", &empty_entries, true, false, None);
    assert!(
        empty_out.contains("heuristic profile, no cached autotune"),
        "expected no-cache heuristic notice in profile list, got:\n{empty_out}"
    );

    // 2. Seed a partial cache entry (complete=false, 15 of 19 steps) -> profile list hydrates
    //    from it and shows the visible partial-cache warning with `bench --resume`.
    let key = BenchCacheKey::build_full(
        &model,
        identity.engine_version.as_deref(),
        &identity.engine_backends,
        &hw,
        false,
        Some(OptimizationGoal::Fast),
        None,
    );
    let mut fast_cfg = EngineConfig::new(&model.path);
    fast_cfg.threads = Some(5);
    fast_cfg.gpu_layers = Some(0);
    let meas = BenchMeasurement {
        pp_tokens_per_sec: 120.0,
        tg_tokens_per_sec: 20.4,
        pp_samples: vec![120.0],
        tg_samples: vec![20.4],
        repetitions: 3,
        n_prompt: 512,
        n_gen: 128,
        warmup_discarded: true,
        elapsed_ms: 600_000,
        throttling_detected: false,
        build_number: Some(13091),
        build_commit: None,
        backends: Some("vulkan".to_owned()),
    };
    let profiles = generate_three_profiles(&hw, &model, None, Some("13091"), &fast_cfg, &meas, &[]);
    let partial_report = TunerReport {
        schema: TUNER_REPORT_SCHEMA_V2.to_owned(),
        cache_key: key.clone(),
        cache_key_digest: key.digest(),
        from_cache: false,
        completed: false,
        budget_exhausted: true,
        steps_done: Some(15),
        steps_total: Some(19),
        saved_to_cache: true,
        selected_goal: OptimizationGoal::Fast,
        model_name: "Llama-3.2-3B".to_owned(),
        quantization: "Q4_K_M".to_owned(),
        engine_version: Some("13091".to_owned()),
        power_state: Some(PowerState::Ac),
        extended_thermal_test: false,
        throttling_detected: false,
        elapsed_ms: 600_000,
        defaults_config: None,
        defaults_pp_tps: None,
        defaults_tg_tps: None,
        baseline_config: fast_cfg.clone(),
        baseline_pp_tps: 120.0,
        baseline_tg_tps: 20.4,
        chosen_config: fast_cfg,
        chosen_pp_tps: 120.0,
        chosen_tg_tps: 20.4,
        tg_improvement_percent: 0.0,
        pp_improvement_percent: 0.0,
        tg_delta_vs_defaults_percent: None,
        pp_delta_vs_defaults_percent: None,
        tg_delta_vs_heuristic_percent: 0.0,
        pp_delta_vs_heuristic_percent: 0.0,
        defaults_were_already_best: false,
        heuristic_was_already_best: true,
        profiles,
        trials: Vec::new(),
        alternatives: Vec::new(),
        warnings: Vec::new(),
    };
    let mut cache = BenchCacheStore::new();
    assert!(cache.upsert(key, partial_report.clone()));
    cache
        .save_to_path(&paths.bench_cache_path())
        .expect("save partial cache");

    let partial_res = resolve_cli_builtin_profiles(&ctx);
    assert_eq!(
        partial_res.partial_cache,
        Some(PartialCacheNotice {
            steps_done: 15,
            steps_total: 19
        })
    );
    let partial_notice = partial_res.partial_cache.clone();
    let has_cached = !partial_res.hydrated_goals.is_empty();
    assert!(has_cached);
    let partial_entries: Vec<CliResolvedProfileEntry> = partial_res
        .into_profiles_with_source()
        .into_iter()
        .map(|(resolved, source)| CliResolvedProfileEntry {
            resolved,
            source: source.into(),
        })
        .collect();
    assert_eq!(partial_entries[0].resolved.profile.config.threads, Some(5));
    let partial_out = format_profile_list_text(
        "builtin:fast",
        &partial_entries,
        true,
        has_cached,
        partial_notice.as_ref(),
    );
    assert!(
        partial_out.contains("partial result (15 of 19 steps)")
            && partial_out.contains("bench --resume"),
        "expected partial cache warning in profile list, got:\n{partial_out}"
    );

    let report_out = format_tuner_report_text(&partial_report);
    assert!(
        report_out.contains("Cache: saved partial result (15 of 19 steps)")
            && report_out.contains("--resume"),
        "expected explicit partial cache status in bench report, got:\n{report_out}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn t04_cli_report_and_profile_list_label_measured_vs_estimated_lightweight() {
    let hw = HardwareFingerprint {
        schema: speedia_core::hardware::HARDWARE_SCHEMA_V1.to_owned(),
        cpu: speedia_core::hardware::CpuInfo {
            model: speedia_core::hardware::Detected::known("AMD Ryzen 5 7530U".to_owned()),
            arch: "x86_64".to_owned(),
            physical_cores: speedia_core::hardware::Detected::known(6),
            logical_cores: speedia_core::hardware::Detected::known(12),
            instruction_sets: vec!["avx2".to_owned()],
        },
        ram: speedia_core::hardware::RamInfo {
            total_bytes: speedia_core::hardware::Detected::known(32 * 1024 * 1024 * 1024),
            available_bytes: speedia_core::hardware::Detected::known(20 * 1024 * 1024 * 1024),
            speed_mts: speedia_core::hardware::Detected::known(3200),
            channels: speedia_core::hardware::Detected::known(2),
            memory_type: speedia_core::hardware::Detected::known("DDR4".to_owned()),
            module_count: speedia_core::hardware::Detected::known(2),
        },
        gpus: Vec::new(),
        gpu_detection_note: None,
        gpu_detection_note_code: None,
        os: speedia_core::hardware::OsInfo {
            family: "windows".to_owned(),
            name: speedia_core::hardware::Detected::known("Windows 11".to_owned()),
            version: speedia_core::hardware::Detected::known("26300".to_owned()),
        },
        power: speedia_core::hardware::Detected::known(PowerState::Ac),
    };
    let model = ModelInfo {
        schema: speedia_core::gguf::MODEL_SCHEMA_V1.to_owned(),
        path: "C:\\models\\llama-3.2-3b-q4_k_m.gguf".to_owned(),
        file_size_bytes: 2 * 1024 * 1024 * 1024,
        fast_hash: "t04hash".to_owned(),
        metadata: speedia_core::gguf::GgufMetadata {
            version: 3,
            tensor_count: 255,
            metadata_kv_count: 20,
            architecture: "llama".to_owned(),
            name: Some("Llama-3.2-3B".to_owned()),
            size_label: Some("3B".to_owned()),
            general_type: Some("model".to_owned()),
            file_type: Some(15),
            quantization: speedia_core::gguf::QuantizationType::Q4KM,
            quantization_version: Some(2),
            n_layer: 28,
            n_embd: 3072,
            n_head: 24,
            n_head_kv: 8,
            key_length: Some(128),
            value_length: Some(128),
            context_length: 131072,
            sliding_window: None,
            expert_count: None,
            expert_used_count: None,
            split_count: None,
            split_no: None,
        },
        split_files_found: None,
        split_files_missing: None,
    };
    let mut fast_cfg = suggest_config(
        &hw,
        Some(&model),
        OptimizationGoal::Fast,
        None,
        "127.0.0.1",
        8080,
    )
    .config;
    fast_cfg.threads = Some(6);
    fast_cfg.batch_size = Some(2048);
    fast_cfg.ubatch_size = Some(512);
    let fast_meas = speedia_core::tuner::BenchMeasurement {
        pp_tokens_per_sec: 126.5,
        tg_tokens_per_sec: 20.4,
        pp_samples: vec![126.5],
        tg_samples: vec![20.4],
        repetitions: 3,
        n_prompt: 512,
        n_gen: 128,
        warmup_discarded: true,
        elapsed_ms: 100,
        throttling_detected: false,
        build_number: Some(13091),
        build_commit: None,
        backends: Some("CPU".to_owned()),
    };

    let key = speedia_core::tuner::BenchCacheKey::build(&model, Some("13091"), &hw, false);
    let build_report =
        |profiles: Vec<speedia_core::tuner::TunedProfileEntry>| speedia_core::tuner::TunerReport {
            schema: speedia_core::tuner::TUNER_REPORT_SCHEMA_V2.to_owned(),
            cache_key_digest: key.digest(),
            cache_key: key.clone(),
            from_cache: false,
            completed: true,
            budget_exhausted: false,
            steps_done: Some(10),
            steps_total: Some(10),
            saved_to_cache: true,
            selected_goal: OptimizationGoal::Fast,
            model_name: "Llama-3.2-3B".to_owned(),
            quantization: "Q4_K_M".to_owned(),
            engine_version: Some("13091".to_owned()),
            power_state: Some(PowerState::Ac),
            extended_thermal_test: false,
            throttling_detected: false,
            elapsed_ms: 5000,
            defaults_config: None,
            defaults_pp_tps: None,
            defaults_tg_tps: None,
            baseline_config: fast_cfg.clone(),
            baseline_pp_tps: 126.5,
            baseline_tg_tps: 20.4,
            chosen_config: fast_cfg.clone(),
            chosen_pp_tps: 126.5,
            chosen_tg_tps: 20.4,
            tg_improvement_percent: 0.0,
            pp_improvement_percent: 0.0,
            tg_delta_vs_defaults_percent: None,
            pp_delta_vs_defaults_percent: None,
            tg_delta_vs_heuristic_percent: 0.0,
            pp_delta_vs_heuristic_percent: 0.0,
            defaults_were_already_best: false,
            heuristic_was_already_best: true,
            profiles,
            trials: Vec::new(),
            alternatives: Vec::new(),
            warnings: Vec::new(),
        };

    // 1. Unmeasured lightweight -> [estimated] in bench report and profile list
    let unmeasured_profiles = speedia_core::tuner::generate_three_profiles(
        &hw,
        &model,
        None,
        Some("13091"),
        &fast_cfg,
        &fast_meas,
        &[],
    );
    let light_cfg = unmeasured_profiles
        .iter()
        .find(|p| p.profile.goal == OptimizationGoal::Lightweight)
        .expect("light")
        .profile
        .config
        .clone();
    let unmeasured_report = build_report(unmeasured_profiles.clone());
    let unmeasured_report_text = format_tuner_report_text(&unmeasured_report);
    let light_line_est = unmeasured_report_text
        .lines()
        .find(|l| l.contains("[builtin:lightweight]"))
        .expect("lightweight line");
    assert!(
        light_line_est.contains("[estimated]"),
        "unmeasured lightweight must show [estimated]: {light_line_est}"
    );
    let fast_line = unmeasured_report_text
        .lines()
        .find(|l| l.contains("[builtin:fast]"))
        .expect("fast line");
    assert!(
        fast_line.contains("[measured]"),
        "measured fast must show [measured]: {fast_line}"
    );

    let list_entries_est: Vec<CliResolvedProfileEntry> = unmeasured_profiles
        .into_iter()
        .map(|p| CliResolvedProfileEntry {
            resolved: speedia_core::profile::ResolvedProfile {
                profile: p.profile,
                plan: Some(p.plan),
                notes: Vec::new(),
            },
            source: CliProfileSource::Cache,
        })
        .collect();
    let list_text_est =
        format_profile_list_text("builtin:fast", &list_entries_est, true, true, None);
    let list_light_est = list_text_est
        .lines()
        .find(|l| l.contains("[builtin:lightweight]"))
        .expect("list lightweight line");
    assert!(
        list_light_est.contains("[estimated]"),
        "profile list must show [estimated] for unmeasured lightweight: {list_light_est}"
    );

    // 2. Directly measured lightweight -> [measured] in bench report and profile list
    let measured_trial = speedia_core::tuner::BenchTrial {
        step: TunerStep::UbatchSize,
        candidate_label: "Micro-batch size: -ub 256".to_owned(),
        config: light_cfg,
        measurement: Some(speedia_core::tuner::BenchMeasurement {
            pp_tokens_per_sec: 95.2,
            tg_tokens_per_sec: 17.8,
            ..fast_meas.clone()
        }),
        outcome: speedia_core::tuner::TrialOutcome::Accepted,
        tg_delta_percent: Some(0.0),
        pp_delta_percent: Some(0.0),
        note: None,
    };
    let measured_profiles = speedia_core::tuner::generate_three_profiles(
        &hw,
        &model,
        None,
        Some("13091"),
        &fast_cfg,
        &fast_meas,
        &[measured_trial],
    );
    let measured_report = build_report(measured_profiles.clone());
    let measured_report_text = format_tuner_report_text(&measured_report);
    let light_line_meas = measured_report_text
        .lines()
        .find(|l| l.contains("[builtin:lightweight]"))
        .expect("measured lightweight line");
    assert!(
        light_line_meas.contains("[measured]") && light_line_meas.contains("17.8 tok/s gen"),
        "directly measured lightweight must show [measured] with exact speed: {light_line_meas}"
    );

    let list_entries_meas: Vec<CliResolvedProfileEntry> = measured_profiles
        .into_iter()
        .map(|p| CliResolvedProfileEntry {
            resolved: speedia_core::profile::ResolvedProfile {
                profile: p.profile,
                plan: Some(p.plan),
                notes: Vec::new(),
            },
            source: CliProfileSource::Cache,
        })
        .collect();
    let list_text_meas =
        format_profile_list_text("builtin:fast", &list_entries_meas, true, true, None);
    let list_light_meas = list_text_meas
        .lines()
        .find(|l| l.contains("[builtin:lightweight]"))
        .expect("list measured lightweight line");
    assert!(
        list_light_meas.contains("[measured]") && list_light_meas.contains("17.8 tok/s gen"),
        "profile list must show [measured] for directly measured lightweight: {list_light_meas}"
    );
}

#[test]
fn t05_cli_outputs_never_contain_rust_option_debug_formatting() {
    let hw = HardwareFingerprint {
        schema: speedia_core::hardware::HARDWARE_SCHEMA_V1.to_owned(),
        cpu: speedia_core::hardware::CpuInfo {
            model: speedia_core::hardware::Detected::known("AMD Ryzen 5 7530U".to_owned()),
            arch: "x86_64".to_owned(),
            physical_cores: speedia_core::hardware::Detected::known(6),
            logical_cores: speedia_core::hardware::Detected::known(12),
            instruction_sets: vec!["avx2".to_owned()],
        },
        ram: speedia_core::hardware::RamInfo {
            total_bytes: speedia_core::hardware::Detected::known(32 * 1024 * 1024 * 1024),
            available_bytes: speedia_core::hardware::Detected::known(20 * 1024 * 1024 * 1024),
            speed_mts: speedia_core::hardware::Detected::known(3200),
            channels: speedia_core::hardware::Detected::known(2),
            memory_type: speedia_core::hardware::Detected::known("DDR4".to_owned()),
            module_count: speedia_core::hardware::Detected::known(2),
        },
        gpus: Vec::new(),
        gpu_detection_note: None,
        gpu_detection_note_code: None,
        os: speedia_core::hardware::OsInfo {
            family: "windows".to_owned(),
            name: speedia_core::hardware::Detected::known("Windows 11".to_owned()),
            version: speedia_core::hardware::Detected::known("26300".to_owned()),
        },
        power: speedia_core::hardware::Detected::known(PowerState::Ac),
    };
    let model = ModelInfo {
        schema: speedia_core::gguf::MODEL_SCHEMA_V1.to_owned(),
        path: "C:\\models\\llama-3.2-3b-q4_k_m.gguf".to_owned(),
        file_size_bytes: 2 * 1024 * 1024 * 1024,
        fast_hash: "t05hash".to_owned(),
        metadata: speedia_core::gguf::GgufMetadata {
            version: 3,
            tensor_count: 255,
            metadata_kv_count: 20,
            architecture: "llama".to_owned(),
            name: Some("Llama-3.2-3B".to_owned()),
            size_label: Some("3B".to_owned()),
            general_type: Some("model".to_owned()),
            file_type: Some(15),
            quantization: speedia_core::gguf::QuantizationType::Q4KM,
            quantization_version: Some(2),
            n_layer: 28,
            n_embd: 3072,
            n_head: 24,
            n_head_kv: 8,
            key_length: Some(128),
            value_length: Some(128),
            context_length: 131072,
            sliding_window: None,
            expert_count: None,
            expert_used_count: None,
            split_count: None,
            split_no: None,
        },
        split_files_found: None,
        split_files_missing: None,
    };

    let suggestion = suggest_config(
        &hw,
        Some(&model),
        OptimizationGoal::Fast,
        None,
        "127.0.0.1",
        8080,
    );
    let suggest_out = format_profile_suggest_text(&suggestion);
    assert!(
        !suggest_out.contains("Some(") && !suggest_out.contains("None"),
        "profile suggest output must not contain Rust Option debug formatting:\n{suggest_out}"
    );

    let mut fast_cfg = suggestion.config.clone();
    fast_cfg.threads = Some(6);
    fast_cfg.ctx_size = Some(8192);
    fast_cfg.gpu_layers = None;
    fast_cfg.batch_size = Some(2048);
    fast_cfg.ubatch_size = Some(512);
    let fast_meas = speedia_core::tuner::BenchMeasurement {
        pp_tokens_per_sec: 126.5,
        tg_tokens_per_sec: 20.4,
        pp_samples: vec![126.5],
        tg_samples: vec![20.4],
        repetitions: 3,
        n_prompt: 512,
        n_gen: 128,
        warmup_discarded: true,
        elapsed_ms: 100,
        throttling_detected: false,
        build_number: Some(13091),
        build_commit: None,
        backends: Some("CPU".to_owned()),
    };
    let profiles = speedia_core::tuner::generate_three_profiles(
        &hw,
        &model,
        None,
        Some("13091"),
        &fast_cfg,
        &fast_meas,
        &[],
    );

    let key = speedia_core::tuner::BenchCacheKey::build(&model, Some("13091"), &hw, false);
    let report = speedia_core::tuner::TunerReport {
        schema: speedia_core::tuner::TUNER_REPORT_SCHEMA_V2.to_owned(),
        cache_key_digest: key.digest(),
        cache_key: key,
        from_cache: false,
        completed: true,
        budget_exhausted: false,
        steps_done: Some(10),
        steps_total: Some(10),
        saved_to_cache: true,
        selected_goal: OptimizationGoal::Fast,
        model_name: "Llama-3.2-3B".to_owned(),
        quantization: "Q4_K_M".to_owned(),
        engine_version: Some("13091".to_owned()),
        power_state: Some(PowerState::Ac),
        extended_thermal_test: false,
        throttling_detected: false,
        elapsed_ms: 5000,
        defaults_config: None,
        defaults_pp_tps: None,
        defaults_tg_tps: None,
        baseline_config: fast_cfg.clone(),
        baseline_pp_tps: 126.5,
        baseline_tg_tps: 20.4,
        chosen_config: fast_cfg,
        chosen_pp_tps: 126.5,
        chosen_tg_tps: 20.4,
        tg_improvement_percent: 0.0,
        pp_improvement_percent: 0.0,
        tg_delta_vs_defaults_percent: None,
        pp_delta_vs_defaults_percent: None,
        tg_delta_vs_heuristic_percent: 0.0,
        pp_delta_vs_heuristic_percent: 0.0,
        defaults_were_already_best: false,
        heuristic_was_already_best: true,
        profiles: profiles.clone(),
        trials: Vec::new(),
        alternatives: Vec::new(),
        warnings: Vec::new(),
    };
    let bench_out = format_tuner_report_text(&report);
    assert!(
        !bench_out.contains("Some(") && !bench_out.contains("None"),
        "bench output must not contain Rust Option debug formatting:\n{bench_out}"
    );
    assert!(
        bench_out.contains("-t 6 -c 8192 -b 2048 -ub 512"),
        "bench output should format defined flags cleanly without None fields:\n{bench_out}"
    );

    let list_entries: Vec<CliResolvedProfileEntry> = profiles
        .into_iter()
        .map(|p| CliResolvedProfileEntry {
            resolved: speedia_core::profile::ResolvedProfile {
                profile: p.profile,
                plan: Some(p.plan),
                notes: Vec::new(),
            },
            source: CliProfileSource::Cache,
        })
        .collect();
    let list_out = format_profile_list_text("builtin:fast", &list_entries, true, true, None);
    assert!(
        !list_out.contains("Some(") && !list_out.contains("None"),
        "profile list output must not contain Rust Option debug formatting:\n{list_out}"
    );
}

#[test]
fn t06_cli_progress_formatter_skips_duplicate_lines_and_finishes_at_n_of_n() {
    let mut last = None;
    let sample_trial = speedia_core::tuner::BenchTrial {
        step: TunerStep::Threads,
        candidate_label: "Threads: -t 3".to_owned(),
        config: EngineConfig::new("m.gguf"),
        measurement: Some(speedia_core::tuner::BenchMeasurement {
            pp_tokens_per_sec: 126.4,
            tg_tokens_per_sec: 20.4,
            pp_samples: vec![126.4],
            tg_samples: vec![20.4],
            repetitions: 3,
            n_prompt: 512,
            n_gen: 128,
            warmup_discarded: true,
            elapsed_ms: 100,
            throttling_detected: false,
            build_number: Some(13091),
            build_commit: None,
            backends: Some("Vulkan".to_owned()),
        }),
        outcome: speedia_core::tuner::TrialOutcome::RejectedNoise,
        tg_delta_percent: Some(0.0),
        pp_delta_percent: Some(-0.1),
        note: None,
    };

    let pre_ev = speedia_core::tuner::TunerProgressEvent {
        phase: TunerStep::Threads,
        completed_trials: 1,
        estimated_total_trials: 10,
        percent: 10.0,
        elapsed_secs: 5,
        budget_secs: 600,
        current_candidate_label: "Threads: -t 3".to_owned(),
        baseline_tg: Some(20.4),
        best_tg: Some(20.4),
        best_pp: Some(126.5),
        last_trial: None,
        resumed_from_checkpoint: false,
        notice: None,
    };
    assert!(
        format_tuner_progress_line(&pre_ev, &mut last).is_none(),
        "pre-trial event without new result must not print a duplicate line"
    );

    let post_ev = speedia_core::tuner::TunerProgressEvent {
        completed_trials: 2,
        percent: 20.0,
        last_trial: Some(sample_trial),
        ..pre_ev.clone()
    };
    let line1 = format_tuner_progress_line(&post_ev, &mut last).expect("post-trial line");
    assert!(
        line1.contains("[2/10") && line1.contains("20.4 tok/s gen") && line1.contains("(noise)"),
        "post-trial line should include measured speed and outcome: {line1}"
    );
    assert!(
        format_tuner_progress_line(&post_ev, &mut last).is_none(),
        "identical consecutive line must be suppressed"
    );

    let final_gen = speedia_core::tuner::TunerProgressEvent {
        phase: TunerStep::GeneratingProfiles,
        completed_trials: 10,
        estimated_total_trials: 10,
        percent: 100.0,
        current_candidate_label: "Generating Fast, Long Context, and Lightweight profiles"
            .to_owned(),
        last_trial: None,
        ..pre_ev
    };
    let gen_line =
        format_tuner_progress_line(&final_gen, &mut last).expect("GeneratingProfiles line");
    assert!(
        gen_line.contains("[10/10 100%]"),
        "final progress line must reach N/N (100%): {gen_line}"
    );
}

#[test]
fn t08_dry_run_suppresses_stale_journal_warning_and_replaces_pid_0() {
    let root = std::env::temp_dir().join(format!("speedia_cli_t08_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create temp dir");
    let journal_path = root.join("restore.json");

    // Seed a stale process priority entry in restore.json.
    let mut journal = speedia_core::restore::RestoreJournal::new();
    journal.push(speedia_core::restore::RestoreEntry {
        id: "stale-1".to_owned(),
        created_at_unix_ms: 1_700_000_000_000,
        owner_pid: 999_999,
        session_id: Some("sess-stale".to_owned()),
        engine_pid: Some(17048),
        engine_process_created_at_100ns: None,
        engine_image_name: None,
        action: speedia_core::restore::RestoreAction::ProcessPriority {
            pid: 17048,
            original_priority: ProcessPriority::Normal,
            target_priority: ProcessPriority::AboveNormal,
        },
    });
    journal
        .save_to_path(&journal_path)
        .expect("seed stale restore.json");

    let platform = Arc::new(speedia_platform::MockPlatform::windows_with_high_performance());
    let dry_guard = SystemGuard::new(journal_path.clone(), platform.clone(), true);

    // 1. In dry-run mode, do NOT trigger "previous unexpected shutdown" notice and do NOT alter restore.json.
    assert!(
        run_startup_recovery_if_applicable(&dry_guard, true).is_none(),
        "dry-run must not warn about previous unexpected shutdown when journal is unmodified"
    );
    let after_dry = speedia_core::restore::RestoreJournal::load_from_path(&journal_path)
        .expect("reload restore.json");
    assert_eq!(after_dry.entries.len(), 1);

    // 2. Dry-run output must replace 'PID 0' with 'the engine process'.
    let tuning = SystemTuningOptions {
        dry_run: true,
        process_priority: ProcessPriority::AboveNormal,
        ..SystemTuningOptions::default()
    };
    let dry_out = format_dry_run_safety_output(&dry_guard, &tuning);
    assert!(
        !dry_out.contains("PID 0"),
        "dry-run output must never mention 'PID 0':\n{dry_out}"
    );
    assert!(
        dry_out.contains("the engine process"),
        "dry-run output should refer to 'the engine process':\n{dry_out}"
    );

    // 3. In real (non-dry-run) mode, startup recovery STILL detects and cleans the stale entry.
    let real_guard = SystemGuard::new(journal_path, platform, false);
    let recovery = run_startup_recovery_if_applicable(&real_guard, false)
        .expect("real run must recover stale journal entry");
    assert!(recovery.found_pending_entries);
    assert!(recovery.recovered);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn e6_04_telemetry_text_labels_acpi_thermal_zone_without_cpu_or_gpu() {
    use speedia_core::telemetry::{HardwareTelemetrySample, TelemetryUnavailableCode};
    use speedia_engine::TelemetrySample;

    let mut hw = HardwareTelemetrySample::all_unavailable(
        "GPU temp unavailable",
        TelemetryUnavailableCode::GpuTemperatureUnavailable,
    );
    hw.system_temperature_celsius = Detected::known(63.4);
    hw.system_temperature_unavailable_code = None;
    hw.temperature_source = Some("windows_acpi_thermal_zone".to_owned());

    let sample = TelemetrySample {
        timestamp_unix_ms: 1_700_000_000_000,
        engine_status: EngineStatus::Stopped,
        engine_pid: None,
        system_cpu_percent: Detected::known(15.0),
        system_ram_used_bytes: Detected::known(8 * 1024 * 1024 * 1024),
        system_ram_total_bytes: Detected::known(32 * 1024 * 1024 * 1024),
        engine_cpu_percent: None,
        engine_ram_bytes: None,
        tokens_per_sec: Detected::unknown("stopped"),
        prompt_tokens_per_sec: Detected::unknown("stopped"),
        tokens_unavailable_code: Some(TelemetryUnavailableCode::EngineNotRunning),
        requests_processing: None,
        hardware: hw,
    };

    let text = format_telemetry_sample_text(&sample);
    let sensor_line = text
        .lines()
        .find(|line| line.contains("63.4 C"))
        .expect("expected thermal zone reading line");
    let label = sensor_line.split(':').next().unwrap_or("");
    assert_eq!(label, "System thermal zone temperature");
    assert!(
        !label.to_ascii_uppercase().contains("CPU") && !label.to_ascii_uppercase().contains("GPU"),
        "thermal zone sensor label must not contain CPU or GPU: '{label}'"
    );
    assert!(
        text.contains("not a dedicated CPU or GPU sensor"),
        "expected brief explanation under thermal zone reading:\n{text}"
    );

    // When unavailable, show unavailable with reason and omit live-reading note.
    let mut unavailable_sample = sample;
    unavailable_sample.hardware.system_temperature_celsius =
        Detected::unknown("no reliable thermal zone");
    unavailable_sample.hardware.temperature_source = None;
    let unavailable_text = format_telemetry_sample_text(&unavailable_sample);
    assert!(
        unavailable_text
            .contains("System thermal zone temperature: unavailable (no reliable thermal zone)"),
        "expected unavailable reason:\n{unavailable_text}"
    );
    assert!(
        !unavailable_text.contains("not a dedicated CPU or GPU sensor"),
        "live-reading note should not appear when sensor is unavailable:\n{unavailable_text}"
    );
}

#[test]
fn stage8_cli_parses_ollama_run_and_probe_flags() {
    let parsed_run = Cli::try_parse_from([
        "speedia-cli",
        "run",
        "--engine",
        "ollama",
        "qwen2.5:3b",
        "--port",
        "11435",
        "--ctx",
        "8192",
        "--flash-attn",
        "on",
        "--kv-type",
        "q8-0",
        "--dry-run",
    ])
    .expect("parse ollama run args");
    match parsed_run.command {
        Command::Run(args) => {
            assert_eq!(args.engine, CliEngineKind::Ollama);
            assert_eq!(
                args.model.as_deref().and_then(|p| p.to_str()),
                Some("qwen2.5:3b")
            );
            assert_eq!(args.port, Some(11435));
            assert_eq!(args.ctx, Some(8192));
            assert!(args.dry_run);
        }
        other => panic!("expected Run command, got {other:?}"),
    }

    let parsed_probe = Cli::try_parse_from([
        "speedia-cli",
        "engine",
        "probe",
        "--engine",
        "ollama",
        "--json",
    ])
    .expect("parse ollama probe args");
    match parsed_probe.command {
        Command::Engine {
            action: EngineCommand::Probe { engine, json, .. },
        } => {
            assert_eq!(engine, CliEngineKind::Ollama);
            assert!(json);
        }
        other => panic!("expected Engine Probe command, got {other:?}"),
    }
}

#[test]
fn parses_router_bridge_cli_flags_and_resolves_precedence() {
    use crate::commands::run::resolve_cli_router_bridge;

    let enabled = Cli::try_parse_from(["speedia-cli", "run", "model.gguf", "--router-bridge"])
        .expect("parse --router-bridge");
    assert!(matches!(
        enabled.command,
        Command::Run(RunArgs {
            router_bridge: true,
            no_router_bridge: false,
            ..
        })
    ));

    let disabled = Cli::try_parse_from(["speedia-cli", "run", "model.gguf", "--no-router-bridge"])
        .expect("parse --no-router-bridge");
    assert!(matches!(
        disabled.command,
        Command::Run(RunArgs {
            router_bridge: false,
            no_router_bridge: true,
            ..
        })
    ));

    assert!(
        Cli::try_parse_from([
            "speedia-cli",
            "run",
            "model.gguf",
            "--router-bridge",
            "--no-router-bridge",
        ])
        .is_err(),
        "conflicting router-bridge flags must be rejected"
    );

    assert!(!resolve_cli_router_bridge(false, false, false));
    assert!(resolve_cli_router_bridge(false, false, true));
    assert!(resolve_cli_router_bridge(true, false, false));
    assert!(!resolve_cli_router_bridge(false, true, true));
}

#[test]
fn bench_report_cli_parsing_export_validation_and_inspect() {
    use crate::commands::bench::{
        find_complete_cached_report_for_export, format_bench_report_summary,
        load_and_parse_bench_report_file, validate_bench_args_compatibility,
        validate_bench_report_export_path,
    };
    use speedia_core::bench_report::{BenchReportV1, MAX_BENCH_REPORT_BYTES};
    use speedia_core::tuner::{BenchCacheKey, BenchCacheStore, TUNER_REPORT_SCHEMA_V2};

    let root = std::env::temp_dir().join(format!("speedia_cli_bench_rep_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root.join("app_data"));
    paths.ensure_dirs().expect("ensure dirs");
    let out_dir = root.join("exports");
    std::fs::create_dir_all(&out_dir).expect("create out dir");

    // 1. Clap parsing preserves `bench <model>` and supports `bench --from-report` & `bench-report`.
    let bench_plain =
        Cli::try_parse_from(["speedia-cli", "bench", "model.gguf"]).expect("parse plain bench");
    assert!(matches!(bench_plain.command, Command::Bench(_)));

    let bench_seed = Cli::try_parse_from([
        "speedia-cli",
        "bench",
        "model.gguf",
        "--from-report",
        "peer.json",
    ])
    .expect("parse bench --from-report");
    if let Command::Bench(args) = bench_seed.command {
        assert!(validate_bench_args_compatibility(&args).is_ok());
    } else {
        panic!("expected Bench command");
    }

    let bench_conflict = Cli::try_parse_from([
        "speedia-cli",
        "bench",
        "model.gguf",
        "--from-report",
        "peer.json",
        "--resume",
    ])
    .expect("parse conflicting args");
    if let Command::Bench(args) = bench_conflict.command {
        let err = validate_bench_args_compatibility(&args)
            .expect_err("must reject --from-report with --resume");
        assert!(err.contains("--from-report") && err.contains("--resume"));
    } else {
        panic!("expected Bench command");
    }

    let export_cmd = Cli::try_parse_from([
        "speedia-cli",
        "bench-report",
        "export",
        "model.gguf",
        "--goal",
        "long_context",
        "--out",
        "out.json",
    ])
    .expect("parse bench-report export");
    assert!(matches!(
        export_cmd.command,
        Command::BenchReport {
            action: BenchReportCommand::Export { .. }
        }
    ));

    let inspect_cmd =
        Cli::try_parse_from(["speedia-cli", "bench-report", "inspect", "r.json", "--json"])
            .expect("parse bench-report inspect");
    assert!(matches!(
        inspect_cmd.command,
        Command::BenchReport {
            action: BenchReportCommand::Inspect { json: true, .. }
        }
    ));

    // 2. Export destination path guard rejects SpeediaPaths, traversal, and non-.json.
    assert!(validate_bench_report_export_path(&paths, &paths.config_dir.join("r.json")).is_err());
    assert!(validate_bench_report_export_path(&paths, &paths.cache_dir.join("r.json")).is_err());
    assert!(validate_bench_report_export_path(&paths, &paths.logs_dir.join("r.json")).is_err());
    assert!(validate_bench_report_export_path(&paths, &paths.engines_dir.join("r.json")).is_err());
    assert!(validate_bench_report_export_path(&paths, &out_dir.join("../escape.json")).is_err());
    assert!(validate_bench_report_export_path(&paths, &out_dir.join("report.txt")).is_err());
    assert!(validate_bench_report_export_path(&paths, &out_dir.join("report.json")).is_ok());

    // 3. Inspect validates good JSON, rejects unknown fields, rejects > 8 KiB, rejects non-.json.
    let valid_json = r#"{
  "schema": "speedia.bench_report.v1",
  "schemaVersion": 1,
  "speediaVersion": "0.2.2",
  "createdAtUtc": "2027-01-02",
  "hardware": {
    "profile": {
      "schema": "speedia-hw-profile",
      "schemaVersion": 1,
      "ramGb": 30.0,
      "ramType": "ddr4",
      "gpuMemoryType": "uma",
      "cpuVendor": "amd",
      "cpuCores": 6,
      "cpuModel": "AMD Ryzen 5 7530U"
    },
    "osFamily": "windows",
    "cpuArch": "x86_64",
    "ramSpeedMts": 3200,
    "ramChannels": 2,
    "gpuName": "AMD Radeon Graphics",
    "gpuBackend": "vulkan",
    "powerState": "ac",
    "hardwareHash": "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90"
  },
  "model": {
    "modelFastHash": "9f8e7d6c5b4a392817162534435261709f8e7d6c5b4a39281716253443526170",
    "name": "gpt-oss-20b",
    "architecture": "gptoss",
    "sizeLabel": "20B",
    "quantization": "MXFP4_MOE",
    "fileSizeBytes": 12109566496,
    "isMoe": true,
    "expertCount": 32,
    "expertUsedCount": 4
  },
  "engine": { "kind": "llama_cpp", "version": "b13091", "backends": ["vulkan"] },
  "workload": {
    "goal": "fast",
    "workloadSignature": "p512_g128_r3",
    "allowKvQualityLoss": false,
    "extendedThermalTest": false,
    "completed": true,
    "throttlingDetected": false
  },
  "results": {
    "defaultsPpTps": 81.2,
    "defaultsTgTps": 11.2,
    "heuristicPpTps": 79.1,
    "heuristicTgTps": 13.4,
    "chosenPpTps": 79.3,
    "chosenTgTps": 13.52,
    "tgDeltaVsDefaultsPercent": 20.71,
    "ppDeltaVsDefaultsPercent": -2.34,
    "defaultsWereAlreadyBest": false,
    "heuristicWasAlreadyBest": false
  },
  "winningConfig": {
    "threads": 6,
    "gpuLayers": 0,
    "ctxSize": 8192,
    "batchSize": 512,
    "ubatchSize": 512,
    "flashAttn": "on",
    "cacheTypeK": "f16",
    "cacheTypeV": "f16",
    "noMmap": false,
    "mlock": false,
    "noOpOffload": false,
    "cpuMoe": false,
    "nCpuMoe": null
  }
}"#;
    let valid_path = out_dir.join("valid.json");
    std::fs::write(&valid_path, valid_json).expect("write valid");
    let parsed: BenchReportV1 =
        load_and_parse_bench_report_file(&valid_path).expect("parse valid report");
    let summary = format_bench_report_summary(&parsed);
    assert!(summary.contains("gpt-oss-20b"));
    assert!(summary.contains("13.52"));
    assert!(summary.contains("+20.71%"));

    let extra_path = out_dir.join("extra.json");
    std::fs::write(
        &extra_path,
        valid_json.replace(
            "\"schemaVersion\": 1,",
            "\"schemaVersion\": 1, \"hostname\": \"pc\",",
        ),
    )
    .expect("write extra");
    assert!(load_and_parse_bench_report_file(&extra_path).is_err());

    let huge_path = out_dir.join("huge.json");
    std::fs::write(
        &huge_path,
        format!("{valid_json}{}", " ".repeat(MAX_BENCH_REPORT_BYTES)),
    )
    .expect("write huge");
    assert!(load_and_parse_bench_report_file(&huge_path).is_err());

    let txt_path = out_dir.join("report.txt");
    std::fs::write(&txt_path, valid_json).expect("write txt");
    assert!(load_and_parse_bench_report_file(&txt_path).is_err());

    // 4. Export cache selection distinguishes missing, partial, and complete entries.
    let fixture_model =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/small_3b_q4_k_m.gguf");
    let model_info = speedia_core::gguf::read_model_info(&fixture_model).expect("read fixture");
    let hw = HardwareFingerprint {
        schema: speedia_core::hardware::HARDWARE_SCHEMA_V1.to_owned(),
        cpu: speedia_core::hardware::CpuInfo {
            model: Detected::known("AMD Ryzen 5 7530U".to_owned()),
            arch: "x86_64".to_owned(),
            physical_cores: Detected::known(6),
            logical_cores: Detected::known(12),
            instruction_sets: vec!["avx2".to_owned()],
        },
        ram: speedia_core::hardware::RamInfo {
            total_bytes: Detected::known(32 * 1024 * 1024 * 1024),
            available_bytes: Detected::known(20 * 1024 * 1024 * 1024),
            speed_mts: Detected::known(3200),
            channels: Detected::known(2),
            memory_type: Detected::known("DDR4".to_owned()),
            module_count: Detected::known(2),
        },
        gpus: Vec::new(),
        gpu_detection_note: None,
        gpu_detection_note_code: None,
        os: speedia_core::hardware::OsInfo {
            family: "windows".to_owned(),
            name: Detected::known("Windows 11".to_owned()),
            version: Detected::known("26300".to_owned()),
        },
        power: Detected::known(PowerState::Ac),
    };
    let identity = BenchCacheIdentity {
        engine_version: Some("b13091".to_owned()),
        engine_backends: vec!["cpu".to_owned()],
    };
    let mut store = BenchCacheStore::new();
    let missing_err =
        find_complete_cached_report_for_export(&store, &hw, &model_info, &identity, None)
            .expect_err("empty cache must fail");
    assert!(missing_err.contains("speedia-cli bench"));

    let key = BenchCacheKey::build_full(
        &model_info,
        Some("b13091"),
        &["cpu".to_owned()],
        &hw,
        false,
        Some(OptimizationGoal::Fast),
        None,
    );
    let make_report = |completed: bool, budget_exhausted: bool| TunerReport {
        schema: TUNER_REPORT_SCHEMA_V2.to_owned(),
        cache_key_digest: key.digest(),
        cache_key: key.clone(),
        from_cache: false,
        completed,
        budget_exhausted,
        steps_done: Some(4),
        steps_total: Some(8),
        saved_to_cache: true,
        selected_goal: OptimizationGoal::Fast,
        model_name: "small-3b".to_owned(),
        quantization: "Q4_K_M".to_owned(),
        engine_version: Some("b13091".to_owned()),
        power_state: Some(PowerState::Ac),
        extended_thermal_test: false,
        throttling_detected: false,
        elapsed_ms: 1000,
        defaults_config: Some(EngineConfig::new(&model_info.path)),
        defaults_pp_tps: Some(80.0),
        defaults_tg_tps: Some(10.0),
        baseline_config: EngineConfig::new(&model_info.path),
        baseline_pp_tps: 82.0,
        baseline_tg_tps: 11.0,
        chosen_config: EngineConfig::new(&model_info.path),
        chosen_pp_tps: 85.0,
        chosen_tg_tps: 12.0,
        tg_improvement_percent: 20.0,
        pp_improvement_percent: 6.25,
        tg_delta_vs_defaults_percent: Some(20.0),
        pp_delta_vs_defaults_percent: Some(6.25),
        tg_delta_vs_heuristic_percent: 9.09,
        pp_delta_vs_heuristic_percent: 3.66,
        defaults_were_already_best: false,
        heuristic_was_already_best: false,
        profiles: Vec::new(),
        trials: Vec::new(),
        alternatives: Vec::new(),
        warnings: Vec::new(),
    };
    store.upsert(key.clone(), make_report(false, true));
    let partial_err =
        find_complete_cached_report_for_export(&store, &hw, &model_info, &identity, None)
            .expect_err("partial cache must fail");
    assert!(partial_err.contains("--resume"));

    store.upsert(key.clone(), make_report(true, false));
    let ok_rep = find_complete_cached_report_for_export(
        &store,
        &hw,
        &model_info,
        &identity,
        Some(OptimizationGoal::Fast),
    )
    .expect("complete cached report found");
    assert!(ok_rep.completed);

    let _ = std::fs::remove_dir_all(&root);
}
