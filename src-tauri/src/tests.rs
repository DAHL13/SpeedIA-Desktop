use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use speedia_core::OptimizationGoal;
use speedia_core::catalog::ParamCatalog;
use speedia_core::engine_config::{EngineConfig, format_command_line};
use speedia_core::gguf::read_model_info;
use speedia_core::planner::KvCacheType;
use speedia_core::profile::{Profile, ProfileStore};
use speedia_core::restore::{ProcessPriority, SafetyWarningCode, SystemTuningOptions};
use speedia_core::tuner::{
    BenchCacheKey, BenchCacheStore, DEFAULT_TIME_BUDGET_SECS, TunerCheckpoint, TunerOptions,
    TunerOutcome, TunerReport,
};
use speedia_engine::{
    AutoRestartConfig, DEFAULT_HOST, DEFAULT_OLLAMA_PORT, EngineError, EngineKind,
    EngineRuntimeSnapshot, EngineSettings, EngineStatus, InstalledEngineEntry, LifecycleOptions,
    ReleaseAssetOption, ReleaseCatalog, SpeediaPaths, TargetArch, TargetOs, ollama_exe_name,
    save_settings, server_exe_name,
};
use speedia_platform::Platform;

use crate::commands::engine::*;
use crate::commands::hardware::*;
use crate::commands::models::*;
use crate::commands::ollama::*;
use crate::commands::profiles::*;
use crate::commands::tuner::*;
use crate::dto::*;
use crate::startup::*;
use crate::state::*;
use crate::tray_actions::*;
use crate::tuner_controller::*;
use crate::validation::*;
use crate::*;

#[test]
fn app_info_matches_core_and_platform() {
    let info = build_app_info();
    assert_eq!(info.name, "SpeedIA");
    assert!(!info.version.is_empty());
    assert!(!info.platform.is_empty());
}

#[test]
fn collect_hardware_and_plan_fixture_succeeds() {
    let hw = collect_hardware_fingerprint();
    hw.validate().expect("valid hardware schema");

    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("tests")
        .join("fixtures")
        .join("small_3b_q4_k_m.gguf");
    let resp =
        plan_model_for_path(&fixture, Some(4096), Some(KvCacheType::F16)).expect("plan fixture");
    assert_eq!(resp.model.metadata.architecture, "llama");
    assert_eq!(resp.plan.target_ctx, 4096);
}

#[test]
fn plan_missing_model_returns_friendly_error() {
    let missing = PathBuf::from("nonexistent_model_file_12345.gguf");
    assert!(plan_model_for_path(&missing, None, None).is_err());
}

#[test]
fn engine_state_previews_command_and_reports_stopped_by_default() {
    let root = std::env::temp_dir().join(format!("speedia_tauri_test_{}", std::process::id()));
    let paths = SpeediaPaths::from_base_dir(&root);
    let state = AppEngineState::with_platform(
        paths,
        Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
    );

    assert_eq!(state.manager.snapshot().status, EngineStatus::Stopped);

    let cfg = EngineConfig::new("models/tiny.gguf");
    let preview = preview_command_for_state(&state, None, &cfg).expect("preview command");
    assert!(preview.args.iter().any(|a| a == "models/tiny.gguf"));
    assert!(preview.args.iter().any(|a| a == "127.0.0.1"));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn app_state_recovers_orphaned_power_plan_on_startup() {
    let root = std::env::temp_dir().join(format!("speedia_tauri_recovery_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root);
    paths.ensure_dirs().expect("ensure dirs");

    let platform = Arc::new(speedia_platform::MockPlatform::windows_with_high_performance());
    platform.add_running_pid(54321, ProcessPriority::Normal);

    let prior_state = AppEngineState::with_platform(paths.clone(), platform.clone());
    prior_state
        .system_guard
        .apply_for_engine(54321, &SystemTuningOptions::default());
    assert_eq!(
        platform.active_plan().map(|p| p.id).as_deref(),
        Some("8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c")
    );
    // Snapshot the active journal before Drop runs, then simulate a process crash where Drop did not execute.
    let crashed_journal =
        std::fs::read_to_string(paths.restore_journal_path()).expect("read active journal");
    drop(prior_state);
    platform.remove_running_pid(54321);
    platform.set_active_plan_direct("8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c");
    std::fs::write(paths.restore_journal_path(), crashed_journal).expect("restore crashed journal");

    let reopened_state = AppEngineState::with_platform(paths.clone(), platform.clone());
    let report = reopened_state.system_guard.recover_on_startup();
    assert!(report.found_pending_entries);
    assert!(report.recovered);
    assert_eq!(
        platform.active_plan().map(|p| p.id).as_deref(),
        Some("381b4222-f694-41f0-9685-ff5bb260df2e")
    );
    assert!(!paths.restore_journal_path().exists());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn param_catalog_and_profile_lifecycle_round_trip() {
    let root = std::env::temp_dir().join(format!(
        "speedia_tauri_profiles_test_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root);
    let state = AppEngineState::with_platform(
        paths.clone(),
        Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
    );

    let catalog = ParamCatalog::default_catalog();
    assert_eq!(catalog.advanced_parameters().len(), 16);

    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("tests")
        .join("fixtures")
        .join("small_3b_q4_k_m.gguf");

    let catalog_res = build_profile_catalog_for_state(&state, Some(&fixture), None)
        .expect("build profile catalog");
    assert_eq!(
        catalog_res.active_profile_id,
        speedia_core::profile::BUILTIN_PROFILE_FAST_ID
    );
    assert_eq!(catalog_res.profiles.len(), 3);

    let fast_cfg = catalog_res.profiles[0]
        .profile
        .config_for_model(&fixture.to_string_lossy());
    let preview = preview_command_for_state(&state, None, &fast_cfg).expect("preview");
    assert_eq!(preview.command_line, format_command_line(&preview.args));

    let export_path = root.join("exported_fast.json");
    catalog_res.profiles[0]
        .profile
        .export_to_path(&export_path)
        .expect("export profile");

    let imported = Profile::import_from_path(&export_path).expect("import profile");
    assert_eq!(imported.config.model_path, "");

    let mut store = ProfileStore::load_from_path(&paths.profiles_path()).expect("load store");
    let custom_id = store.import_profile(imported).expect("store import");
    store.save_to_path(&paths.profiles_path()).expect("save");

    let updated_res = build_profile_catalog_for_state(&state, Some(&fixture), None)
        .expect("reload profile catalog");
    assert_eq!(updated_res.profiles.len(), 4);
    assert!(
        updated_res
            .profiles
            .iter()
            .any(|p| p.profile.id == custom_id)
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn build_profile_catalog_hydrates_builtin_profiles_from_bench_cache() {
    let root =
        std::env::temp_dir().join(format!("speedia_tauri_bench_cache_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root);
    paths.ensure_dirs().expect("ensure dirs");
    let state = AppEngineState::with_platform(
        paths.clone(),
        Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
    );

    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("tests")
        .join("fixtures")
        .join("small_3b_q4_k_m.gguf");
    let model = read_model_info(&fixture).expect("read fixture model");
    let hw = collect_hardware_for_platform(state.platform.as_ref(), &state.paths, None);

    let key = BenchCacheKey::build(&model, None, &hw, false);
    let mut fast_cfg = EngineConfig::new(fixture.to_string_lossy().into_owned());
    fast_cfg.threads = Some(5);
    fast_cfg.batch_size = Some(512);
    let best_meas = speedia_core::tuner::BenchMeasurement {
        pp_tokens_per_sec: 222.5,
        tg_tokens_per_sec: 48.2,
        pp_samples: vec![222.5],
        tg_samples: vec![48.2],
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
    let tuned_profiles = speedia_core::tuner::generate_three_profiles(
        &hw,
        &model,
        None,
        None,
        &fast_cfg,
        &best_meas,
        &[],
    );
    let report = TunerReport {
        schema: speedia_core::tuner::TUNER_REPORT_SCHEMA_V2.to_owned(),
        cache_key: key.clone(),
        cache_key_digest: key.digest(),
        from_cache: false,
        completed: true,
        budget_exhausted: false,
        steps_done: None,
        steps_total: None,
        saved_to_cache: true,
        selected_goal: OptimizationGoal::Fast,
        model_name: "Llama-3.2-3B".to_owned(),
        quantization: "Q4_K_M".to_owned(),
        engine_version: None,
        power_state: hw.power.as_option().copied(),
        extended_thermal_test: false,
        throttling_detected: false,
        elapsed_ms: 1000,
        defaults_config: None,
        defaults_pp_tps: None,
        defaults_tg_tps: None,
        baseline_config: fast_cfg.clone(),
        baseline_pp_tps: 180.0,
        baseline_tg_tps: 35.0,
        chosen_config: fast_cfg,
        chosen_pp_tps: 222.5,
        chosen_tg_tps: 48.2,
        tg_improvement_percent: 37.7,
        pp_improvement_percent: 23.6,
        tg_delta_vs_defaults_percent: None,
        pp_delta_vs_defaults_percent: None,
        tg_delta_vs_heuristic_percent: 37.7,
        pp_delta_vs_heuristic_percent: 23.6,
        defaults_were_already_best: false,
        heuristic_was_already_best: false,
        profiles: tuned_profiles,
        trials: Vec::new(),
        alternatives: Vec::new(),
        warnings: Vec::new(),
    };

    let mut cache_store = BenchCacheStore::new();
    cache_store.upsert(key, report);
    cache_store
        .save_to_path(&paths.bench_cache_path())
        .expect("save bench cache");

    let catalog_res = build_profile_catalog_for_state(&state, Some(&fixture), None)
        .expect("catalog hydrates from bench cache");
    let fast = &catalog_res.profiles[0].profile;
    assert_eq!(fast.config.threads, Some(5));
    assert_eq!(fast.config.batch_size, Some(512));
    assert_eq!(
        fast.bench_result.as_ref().map(|b| b.tg_tokens_per_sec),
        Some(48.2)
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn resolve_release_asset_rejects_traversal_and_resolves_only_catalog_entries() {
    let digest = "a".repeat(64);
    let catalog = ReleaseCatalog {
        tag: "b13090".to_owned(),
        published_at: None,
        prerelease: true,
        os: TargetOs::Windows,
        arch: TargetArch::X86_64,
        assets: vec![ReleaseAssetOption {
            tag: "b13090".to_owned(),
            published_at: None,
            prerelease: true,
            asset_name: "llama-b13090-bin-win-vulkan-x64.zip".to_owned(),
            backend: speedia_engine::EngineBackend::Vulkan,
            backend_detail: "vulkan".to_owned(),
            size_bytes: 123_456,
            sha256: Some(digest),
            download_url: "https://github.com/ggml-org/llama.cpp/releases/download/b13090/llama-b13090-bin-win-vulkan-x64.zip".to_owned(),
            companion_asset: None,
        }],
    };

    assert!(
        resolve_release_asset_from_catalog(
            &catalog,
            "b13090",
            "llama-b13090-bin-win-vulkan-x64.zip"
        )
        .is_ok()
    );
    assert!(matches!(
        resolve_release_asset_from_catalog(&catalog, "b13090", "../evil.bat"),
        Err(EngineError::VerificationFailed(_))
    ));
    assert!(matches!(
        resolve_release_asset_from_catalog(
            &catalog,
            "b99999",
            "llama-b13090-bin-win-vulkan-x64.zip"
        ),
        Err(EngineError::NotFound { .. })
    ));
    assert!(matches!(
        resolve_release_asset_from_catalog(&catalog, "b13090", "other.zip"),
        Err(EngineError::NotFound { .. })
    ));
}

#[test]
fn start_engine_does_not_persist_unvalidated_host_to_engine_json() {
    let root = std::env::temp_dir().join(format!("speedia_h2_02_host_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root);
    paths.ensure_dirs().expect("ensure dirs");

    let valid_name = if cfg!(target_os = "windows") {
        "llama-server.exe"
    } else {
        "llama-server"
    };
    let fake_bin = root.join(valid_name);
    std::fs::write(&fake_bin, b"dummy").expect("write dummy bin");

    let init_settings = EngineSettings {
        custom_binary_path: Some(fake_bin.clone()),
        selected_engine_id: Some("custom:user".to_owned()),
        ..EngineSettings::default()
    };
    save_settings(&paths, &init_settings).expect("save init settings");

    let state = AppEngineState::with_platform(
        paths.clone(),
        Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
    );

    let mut bad_cfg = EngineConfig::new("model.gguf");
    bad_cfg.host = "0.0.0.0".to_owned();

    let res = start_engine_blocking(&state, bad_cfg, LifecycleOptions::default(), None);
    assert!(res.is_err());

    let saved = speedia_engine::load_settings(&paths).expect("load settings");
    assert_eq!(
        saved.host, "127.0.0.1",
        "unvalidated host must never be persisted to engine.json"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn validate_profile_export_path_and_model_path_reject_unc_and_internal_dirs() {
    let root = std::env::temp_dir().join(format!("speedia_h2_02_exp_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root);
    paths.ensure_dirs().expect("ensure dirs");

    // UNC paths rejected everywhere
    assert!(plan_model_for_path(Path::new(r"\\attacker\share\model.gguf"), None, None).is_err());
    assert!(validate_profile_export_path(&paths, Path::new(r"\\attacker\share\p.json")).is_err());

    // Non-.json export destination rejected
    assert!(validate_profile_export_path(&paths, &root.join("evil.bat")).is_err());

    // Writing inside SpeedIA internal directories rejected
    assert!(
        validate_profile_export_path(&paths, &paths.config_dir.join("installed_engines.json"))
            .is_err()
    );
    assert!(validate_profile_export_path(&paths, &paths.engines_dir.join("p.json")).is_err());
    assert!(
        validate_profile_export_path(&paths, &paths.cache_dir.join("../config/engine.json"))
            .is_err()
    );

    // External .json destination accepted
    let external = std::env::temp_dir().join("speedia_exported_profile_test.json");
    assert!(validate_profile_export_path(&paths, &external).is_ok());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn unaccepted_selected_managed_binary_is_never_probed_by_catalog_or_preview() {
    let root = std::env::temp_dir().join(format!("speedia_h02_tauri_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root);
    paths.ensure_dirs().expect("ensure dirs");

    let install_dir = paths.engines_dir.join("llama.cpp").join("b13090-cpu");
    std::fs::create_dir_all(&install_dir).expect("create install dir");
    let bin = install_dir.join(server_exe_name());
    std::fs::write(&bin, b"not-even-executable").expect("write dummy");

    let manifest = speedia_engine::InstalledEngineManifest {
        schema: speedia_engine::INSTALLED_ENGINES_SCHEMA_V1.to_owned(),
        entries: vec![InstalledEngineEntry {
            id: "managed:b13090-cpu".to_owned(),
            tag: "b13090".to_owned(),
            backend: speedia_engine::EngineBackend::Cpu,
            backend_detail: "cpu".to_owned(),
            asset_name: "llama-b13090-bin-win-cpu-x64.zip".to_owned(),
            install_dir,
            binary_path: bin.clone(),
            sha256: "a".repeat(64),
            sha256_verified: true,
            companion_asset_name: None,
            companion_sha256: None,
            size_bytes: 19,
            accepted_by_user: false,
            installed_at_unix: 1,
        }],
    };
    speedia_engine::save_installed_manifest(&paths, &manifest).expect("save manifest");

    let settings = EngineSettings {
        selected_engine_id: Some("managed:b13090-cpu".to_owned()),
        ..EngineSettings::default()
    };
    save_settings(&paths, &settings).expect("save settings");

    let state = AppEngineState::with_platform(
        paths,
        Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
    );

    // Preview, profile catalog, and tuner status must succeed via fallback WITHOUT probing `bin`.
    let cfg = EngineConfig::new("models/demo.gguf");
    let preview =
        preview_command_for_state(&state, Some(&bin), &cfg).expect("preview falls back safely");
    assert_eq!(preview.args[0], server_exe_name());

    let catalog =
        build_profile_catalog_for_state(&state, None, Some(&bin)).expect("catalog succeeds");
    assert!(catalog.supported_flags.is_none());

    let tuner_snap = build_tuner_status_snapshot(&state, None, Some(&bin));
    assert_eq!(tuner_snap.state, TunerStateKind::Idle);

    // Direct probe_cached on the unaccepted binary must fail with NotAccepted.
    assert!(matches!(
        state.manager.probe_cached(&bin),
        Err(EngineError::NotAccepted { .. })
    ));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn corrupt_state_files_are_quarantined_without_blocking_builtin_profiles() {
    let root = std::env::temp_dir().join(format!("speedia_h3_08_tauri_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root);
    paths.ensure_dirs().expect("ensure dirs");

    // Write corrupt engine.json, profiles.json, bench_cache.json, and tuner_checkpoint.json.
    std::fs::write(paths.engine_settings_path(), "{ invalid json").expect("corrupt settings");
    std::fs::write(paths.profiles_path(), "{ \"schema\": \"broken\" }").expect("corrupt profiles");
    std::fs::write(paths.bench_cache_path(), "{ \"schema\": \"broken\" }")
        .expect("corrupt bench cache");
    std::fs::write(paths.tuner_checkpoint_path(), "{ invalid checkpoint")
        .expect("corrupt tuner checkpoint");

    let state = AppEngineState::with_platform(
        paths.clone(),
        Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
    );

    // Built-in profiles still load cleanly instead of failing.
    let catalog = build_profile_catalog_for_state(&state, None, None)
        .expect("built-in profiles work even after corrupt profiles.json");
    assert_eq!(catalog.profiles.len(), 3);
    assert_eq!(
        catalog.active_profile_id,
        speedia_core::profile::BUILTIN_PROFILE_FAST_ID
    );

    // Trigger tuner checkpoint check via status snapshot and bench cache check via cache command.
    let _tuner_snap = build_tuner_status_snapshot(&state, None, None);
    let _ = clear_bench_cache_for_state(&state).expect("quarantine corrupt bench_cache.json");

    let notices = state.quarantine_notices();
    assert!(
        notices.iter().any(|n| n.contains("engine.json")),
        "expected quarantine notice for engine.json, got: {notices:?}"
    );
    assert!(
        notices.iter().any(|n| n.contains("profiles.json")),
        "expected quarantine notice for profiles.json, got: {notices:?}"
    );
    assert!(
        notices.iter().any(|n| n.contains("bench_cache.json")),
        "expected quarantine notice for bench_cache.json, got: {notices:?}"
    );
    assert!(
        notices.iter().any(|n| n.contains("tuner_checkpoint.json")),
        "expected quarantine notice for tuner_checkpoint.json, got: {notices:?}"
    );
    state.dismiss_quarantine_notices();
    assert!(state.quarantine_notices().is_empty());

    // Corrupt files were quarantined to *.corrupt.*.bak instead of silently discarded.
    let config_entries: Vec<String> = std::fs::read_dir(&paths.config_dir)
        .expect("read config dir")
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    let cache_entries: Vec<String> = std::fs::read_dir(&paths.cache_dir)
        .expect("read cache dir")
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        config_entries
            .iter()
            .any(|n| n.starts_with("engine.json.corrupt.") && n.ends_with(".bak")),
        "engine.json backup missing: {config_entries:?}"
    );
    assert!(
        config_entries
            .iter()
            .any(|n| n.starts_with("profiles.json.corrupt.") && n.ends_with(".bak")),
        "profiles.json backup missing: {config_entries:?}"
    );
    assert!(
        cache_entries
            .iter()
            .any(|n| n.starts_with("bench_cache.json.corrupt.") && n.ends_with(".bak")),
        "bench_cache.json backup missing: {cache_entries:?}"
    );
    assert!(
        cache_entries
            .iter()
            .any(|n| n.starts_with("tuner_checkpoint.json.corrupt.") && n.ends_with(".bak")),
        "tuner_checkpoint.json backup missing: {cache_entries:?}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn ipc_bounds_reject_unbounded_lifecycle_options_and_tuner_budget() {
    let root = std::env::temp_dir().join(format!("speedia_h2_08_ipc_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root);
    paths.ensure_dirs().expect("ensure dirs");
    let state = AppEngineState::with_platform(
        paths.clone(),
        Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
    );

    let valid_cfg = EngineConfig::new("model.gguf");
    let bad_cases = [
        LifecycleOptions {
            auto_restart: AutoRestartConfig {
                enabled: true,
                max_attempts: 999,
                backoff_ms: 500,
            },
            ..LifecycleOptions::default()
        },
        LifecycleOptions {
            auto_restart: AutoRestartConfig {
                enabled: true,
                max_attempts: 2,
                backoff_ms: 999_999,
            },
            ..LifecycleOptions::default()
        },
        LifecycleOptions {
            startup_timeout_secs: u64::MAX,
            ..LifecycleOptions::default()
        },
        LifecycleOptions {
            idle_timeout_secs: Some(0),
            ..LifecycleOptions::default()
        },
        LifecycleOptions {
            idle_timeout_secs: Some(u64::MAX),
            ..LifecycleOptions::default()
        },
    ];
    for bad_opts in bad_cases {
        assert!(
            start_engine_blocking(&state, valid_cfg.clone(), bad_opts, None).is_err(),
            "unbounded LifecycleOptions must be rejected"
        );
    }

    // Tuner time_budget_secs bounds
    assert_eq!(
        resolve_tuner_budget_secs(None).unwrap(),
        DEFAULT_TIME_BUDGET_SECS
    );
    assert_eq!(resolve_tuner_budget_secs(Some(60)).unwrap(), 60);
    assert!(resolve_tuner_budget_secs(Some(0)).is_err());
    assert!(resolve_tuner_budget_secs(Some(4)).is_err());
    assert!(resolve_tuner_budget_secs(Some(u64::MAX)).is_err());

    // Profile ID IPC validation
    assert!(validate_ipc_profile_id("builtin:fast").is_ok());
    assert!(validate_ipc_profile_id("custom:my_preset-1").is_ok());
    assert!(validate_ipc_profile_id("../../CON").is_err());
    assert!(validate_ipc_profile_id("bad\nid").is_err());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn tauri_capabilities_are_minimal_and_csp_is_strict() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));

    let cap_raw = std::fs::read_to_string(manifest_dir.join("capabilities/default.json"))
        .expect("read capabilities/default.json");
    let cap_json: serde_json::Value =
        serde_json::from_str(&cap_raw).expect("parse capabilities/default.json");
    let perms: Vec<&str> = cap_json["permissions"]
        .as_array()
        .expect("permissions array")
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert_eq!(
        perms,
        vec!["core:event:allow-listen", "core:event:allow-unlisten"],
        "capabilities/default.json must grant only event listen/unlisten"
    );

    let conf_raw = std::fs::read_to_string(manifest_dir.join("tauri.conf.json"))
        .expect("read tauri.conf.json");
    let conf_json: serde_json::Value =
        serde_json::from_str(&conf_raw).expect("parse tauri.conf.json");
    let csp = conf_json["app"]["security"]["csp"]
        .as_str()
        .expect("CSP string must be configured");
    assert!(
        !csp.contains("'unsafe-inline'") && !csp.contains("'unsafe-eval'"),
        "CSP must not allow unsafe-inline or unsafe-eval: {csp}"
    );
    for required_directive in [
        "default-src 'none'",
        "script-src 'self'",
        "style-src 'self'",
        "object-src 'none'",
        "base-uri 'none'",
        "form-action 'none'",
        "frame-ancestors 'none'",
    ] {
        assert!(
            csp.contains(required_directive),
            "CSP missing required directive '{required_directive}': {csp}"
        );
    }
}

#[test]
fn start_engine_is_blocked_while_autotuner_is_running() {
    let root = std::env::temp_dir().join(format!("speedia_h04_tuner_block_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root);
    paths.ensure_dirs().expect("ensure dirs");

    let state = AppEngineState::with_platform(
        paths,
        Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
    );
    {
        let mut snap = state.tuner.snapshot.lock().expect("lock tuner");
        snap.state = TunerStateKind::Running;
    }
    assert!(state.tuner.is_running());

    let err = start_engine_blocking(
        &state,
        EngineConfig::new("model.gguf"),
        LifecycleOptions::default(),
        None,
    )
    .expect_err("server launch must be blocked while tuner is running");
    assert!(
        err.contains("llama-bench") || err.contains("optimization"),
        "unexpected error: {err}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn tuner_run_guard_recovers_from_worker_panic_and_notifies_join() {
    let tuner = Arc::new(TunerController::new());
    {
        let mut snap = tuner.snapshot.lock().expect("lock snapshot");
        snap.state = TunerStateKind::Running;
    }
    *tuner.cancel_flag.lock().expect("lock cancel") = Some(Arc::new(AtomicBool::new(false)));
    tuner.mark_worker_started();

    let test_root =
        std::env::temp_dir().join(format!("speedia_tuner_guard_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&test_root);
    let test_paths = SpeediaPaths::from_base_dir(&test_root);
    let _ = test_paths.ensure_dirs();
    let test_platform: Arc<dyn Platform> =
        Arc::new(speedia_platform::MockPlatform::windows_with_high_performance());
    let test_state = AppEngineState::with_platform(test_paths, test_platform);
    *test_state.tuner.snapshot.lock().expect("lock snapshot") = TunerRuntimeSnapshot {
        state: TunerStateKind::Running,
        model_path: Some("demo.gguf".to_owned()),
        goal: Some(OptimizationGoal::Fast),
        progress: None,
        report: None,
        cached_report_available: false,
        checkpoint: None,
        error: None,
    };
    let panel_snap = test_state
        .web_panel
        .start(test_state.clone(), None)
        .expect("start web panel");
    let port = panel_snap.active_port.expect("port");
    let token = panel_snap
        .url_with_token
        .as_deref()
        .and_then(|u| u.split("?t=").nth(1))
        .expect("token")
        .to_owned();
    let cookie = {
        use std::io::{Read, Write};
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect");
        s.set_read_timeout(Some(Duration::from_secs(2))).ok();
        s.write_all(
            format!(
                "GET /?t={token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
            )
            .as_bytes(),
        )
        .expect("handshake");
        let mut buf = Vec::new();
        let _ = s.read_to_end(&mut buf);
        let txt = String::from_utf8_lossy(&buf);
        txt.lines()
            .find(|l| l.to_ascii_lowercase().starts_with("set-cookie:"))
            .and_then(|l| l.split_once(':'))
            .and_then(|(_, v)| v.split(';').next())
            .expect("cookie")
            .trim()
            .to_owned()
    };
    let mut sse = std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect sse");
    sse.set_read_timeout(Some(Duration::from_secs(2))).ok();
    {
        use std::io::{Read, Write};
        sse.write_all(
            format!(
                "GET /events HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nAccept: text/event-stream\r\n\r\n"
            )
            .as_bytes(),
        )
        .expect("sse req");
        let mut init = [0u8; 2048];
        let _ = sse.read(&mut init);
    }

    let tuner_for_thread = Arc::clone(&test_state.tuner);
    let wp_for_thread = Arc::clone(&test_state.web_panel);
    let mgr_for_thread = Arc::clone(&test_state.manager);
    let handle = std::thread::spawn(move || {
        let _guard = TunerRunGuard::new(
            tuner_for_thread,
            wp_for_thread,
            mgr_for_thread,
            None,
            Some("demo.gguf".to_owned()),
            Some(OptimizationGoal::Fast),
        );
        panic!("simulated autotune worker panic");
    });
    test_state.tuner.store_worker_handle(handle);

    test_state.tuner.join_with_timeout(Duration::from_secs(2));
    assert!(
        !test_state.tuner.is_running(),
        "TunerController must exit Running state after worker panic"
    );
    let snap = test_state.tuner.snapshot();
    assert_eq!(snap.state, TunerStateKind::Failed);
    assert!(snap.error.is_some());
    assert!(test_state.tuner.cancel_flag.lock().unwrap().is_none());

    let mut sse_out = String::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while !sse_out.contains("\"tuner_running\":false") && std::time::Instant::now() < deadline {
        use std::io::Read;
        let mut buf = [0u8; 2048];
        match sse.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => sse_out.push_str(&String::from_utf8_lossy(&buf[..n])),
            Err(_) => break,
        }
    }
    assert!(
        sse_out.contains("\"tuner_running\":false"),
        "TunerRunGuard must broadcast tuner_running=false over SSE: {sse_out}"
    );
    drop(sse);
    test_state.web_panel.stop();
    test_state.telemetry.shutdown();
    let _ = std::fs::remove_dir_all(&test_root);
}

#[test]
fn lightweight_priority_override_does_not_overwrite_global_engine_settings() {
    let root =
        std::env::temp_dir().join(format!("speedia_h09_prio_override_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root);
    paths.ensure_dirs().expect("ensure dirs");

    let dummy_bin = root.join(server_exe_name());
    std::fs::write(&dummy_bin, b"not-a-real-exe").expect("write dummy bin");
    let mut initial = EngineSettings {
        custom_binary_path: Some(dummy_bin),
        process_priority: ProcessPriority::High,
        ..EngineSettings::default()
    };
    initial.port = 18099;
    save_settings(&paths, &initial).expect("save initial settings");

    let state = AppEngineState::with_platform(
        paths.clone(),
        Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
    );
    let mut opts = LifecycleOptions::default();
    opts.system_tuning.process_priority = ProcessPriority::High;

    let _ = start_engine_blocking(
        &state,
        EngineConfig::new("light.gguf"),
        opts,
        Some(ProcessPriority::Normal),
    );

    let persisted = speedia_engine::load_settings(&paths).expect("reload settings");
    assert_eq!(
        persisted.process_priority,
        ProcessPriority::High,
        "profile priority override must NOT overwrite global process_priority in engine.json"
    );
    assert_eq!(
        state.system_guard.current_tuning_options().process_priority,
        ProcessPriority::High
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn release_workflow_avoids_shell_injection_global_write_and_clobber() {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let release_yml = std::fs::read_to_string(repo_root.join(".github/workflows/release.yml"))
        .expect("read release.yml");

    // 1. No untrusted GitHub expression interpolated inside run: blocks.
    let mut in_run_block = false;
    let mut run_indent = 0_usize;
    for (idx, line) in release_yml.lines().enumerate() {
        let trimmed = line.trim();
        let indent = line.len() - line.trim_start().len();
        if in_run_block && !trimmed.is_empty() && indent <= run_indent {
            in_run_block = false;
        }
        if in_run_block {
            assert!(
                !trimmed.contains("${{ inputs.") && !trimmed.contains("${{ github.ref_name"),
                "release.yml line {} interpolates untrusted expression inside run block: {trimmed}",
                idx + 1
            );
        }
        if trimmed.starts_with("run:") {
            if trimmed.contains("${{ inputs.") || trimmed.contains("${{ github.ref_name") {
                panic!(
                    "release.yml line {} interpolates untrusted expression in run: {trimmed}",
                    idx + 1
                );
            }
            if trimmed.ends_with('|') || trimmed.ends_with('>') {
                in_run_block = true;
                run_indent = indent;
            }
        }
    }

    // 2. Top-level permissions must not grant contents: write globally.
    let before_jobs = release_yml.split("\njobs:").next().unwrap_or(&release_yml);
    assert!(
        !before_jobs.contains("contents: write"),
        "release.yml must not grant global contents: write at workflow root"
    );

    // 3. No --clobber overwriting existing releases; checkout uses persist-credentials: false and tag ref.
    assert!(
        !release_yml.contains("--clobber"),
        "release.yml must not overwrite existing releases with --clobber"
    );
    assert!(
        release_yml.contains("persist-credentials: false"),
        "release.yml checkout must disable persist-credentials"
    );
    assert!(
        release_yml.contains("refs/tags/"),
        "release.yml must check out the resolved release tag ref"
    );
    // 4. publish-release runs without actions/checkout, so gh commands must target the repo explicitly.
    assert!(
        release_yml.contains("GH_REPO: ${{ github.repository }}"),
        "release.yml publish-release must set GH_REPO since it runs without a git checkout"
    );
    assert!(
        release_yml.contains("--repo \"$GH_REPO\""),
        "release.yml gh commands must pass --repo \"$GH_REPO\" explicitly"
    );
    assert!(
        release_yml.contains("--verify-tag"),
        "release.yml gh release create must pass --verify-tag to avoid creating a tag on main"
    );
}

#[test]
fn ci_workflows_pin_action_shas_restrict_permissions_audit_deps_and_harden_packaging() {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    for wf_name in ["ci.yml", "release.yml", "validate-bench-issue.yml"] {
        let content = std::fs::read_to_string(repo_root.join(".github/workflows").join(wf_name))
            .expect("read workflow");
        let mut saw_checkout = false;
        let mut checkout_has_persist_false = false;
        for (idx, line) in content.lines().enumerate() {
            let trimmed = line.trim();
            if let Some(after_uses) = trimmed
                .strip_prefix("- uses:")
                .or_else(|| trimmed.strip_prefix("uses:"))
            {
                let spec = after_uses.trim().split('#').next().unwrap_or("").trim();
                let (_, rev) = spec.split_once('@').unwrap_or_else(|| {
                    panic!("{wf_name}:{} uses action without '@': {spec}", idx + 1)
                });
                assert!(
                    rev.len() == 40 && rev.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
                    "{wf_name}:{} must pin action '{spec}' to a 40-char commit SHA, got '{rev}'",
                    idx + 1
                );
                if spec.starts_with("actions/checkout@") {
                    saw_checkout = true;
                }
            }
            if trimmed == "persist-credentials: false" {
                checkout_has_persist_false = true;
            }
        }
        assert!(
            !saw_checkout || checkout_has_persist_false,
            "{wf_name} actions/checkout must set persist-credentials: false"
        );
    }

    let ci_yml =
        std::fs::read_to_string(repo_root.join(".github/workflows/ci.yml")).expect("read ci.yml");
    assert!(
        ci_yml.contains("permissions:") && ci_yml.contains("contents: read"),
        "ci.yml must declare minimal permissions: contents: read"
    );
    assert!(ci_yml.contains("npm audit"), "ci.yml must run npm audit");
    assert!(
        ci_yml.contains("cargo audit"),
        "ci.yml must run cargo audit"
    );
    assert!(
        ci_yml.contains("cargo deny check"),
        "ci.yml must run cargo deny check"
    );
    assert!(
        ci_yml.contains("clippy::unwrap_used"),
        "ci.yml must enforce clippy::unwrap_used"
    );
    assert!(
        ci_yml.contains("scripts/test_validate_bench_report.py"),
        "ci.yml must run scripts/test_validate_bench_report.py"
    );

    let validate_wf =
        std::fs::read_to_string(repo_root.join(".github/workflows/validate-bench-issue.yml"))
            .expect("read validate-bench-issue.yml");
    assert!(
        validate_wf.contains("permissions: {}")
            && validate_wf.contains("issues: write")
            && validate_wf.contains("ISSUE_BODY: ${{ github.event.issue.body }}"),
        "validate-bench-issue.yml must lock down permissions and pass ISSUE_BODY via env"
    );
    for (idx, line) in validate_wf.lines().enumerate() {
        let trimmed = line.trim();
        if let Some(after_run) = trimmed.strip_prefix("run:") {
            assert!(
                !after_run.contains("${{"),
                "validate-bench-issue.yml:{} must not interpolate expressions in run:",
                idx + 1
            );
        }
    }

    let deny_toml = std::fs::read_to_string(repo_root.join("deny.toml")).expect("read deny.toml");
    assert!(
        deny_toml.contains("allow-wildcard-paths = true"),
        "deny.toml must set allow-wildcard-paths = true for internal workspace path crates"
    );
    assert!(
        !deny_toml.contains("CDLA-Permissive-2.0"),
        "deny.toml must not list unused CDLA-Permissive-2.0 license allowance (H6-10)"
    );
    for manifest_rel in [
        "crates/speedia-core/Cargo.toml",
        "crates/speedia-platform/Cargo.toml",
        "crates/speedia-engine/Cargo.toml",
        "crates/speedia-cli/Cargo.toml",
        "src-tauri/Cargo.toml",
    ] {
        let raw = std::fs::read_to_string(repo_root.join(manifest_rel))
            .expect("read workspace member Cargo.toml");
        assert!(
            raw.contains("publish = false"),
            "{manifest_rel} must set publish = false so cargo deny allow-wildcard-paths applies"
        );
    }
    assert!(
        repo_root.join(".github/dependabot.yml").is_file(),
        ".github/dependabot.yml must exist"
    );

    let pkg_ps1 = std::fs::read_to_string(repo_root.join("scripts/package-windows.ps1"))
        .expect("read package-windows.ps1");
    assert!(
        pkg_ps1.contains("Remove-Item -Recurse -Force $ReleaseDir"),
        "package-windows.ps1 must clean $ReleaseDir before packaging"
    );
    assert!(
        pkg_ps1.contains("Expected NSIS installer") && pkg_ps1.contains("Expected MSI installer"),
        "package-windows.ps1 must throw when requested NSIS or MSI installer is missing"
    );

    let pkg_linux = std::fs::read_to_string(repo_root.join("scripts/package-linux.sh"))
        .expect("read package-linux.sh");
    assert!(
        pkg_linux.contains("set -euo pipefail")
            && pkg_linux.contains("rm -rf \"$STAGING_DIR\" \"$RELEASE_DIR\"")
            && pkg_linux.contains("THIRD_PARTY_LICENSES.txt")
            && pkg_linux.contains("Expected AppImage bundle")
            && pkg_linux.contains("Expected DEB package"),
        "package-linux.sh must harden shell mode, clean output dirs, bundle licenses, and fail on missing bundles"
    );

    let pkg_macos = std::fs::read_to_string(repo_root.join("scripts/package-macos.sh"))
        .expect("read package-macos.sh");
    assert!(
        pkg_macos.contains("set -euo pipefail")
            && pkg_macos.contains("rm -rf \"$STAGING_DIR\" \"$RELEASE_DIR\"")
            && pkg_macos.contains("THIRD_PARTY_LICENSES.txt")
            && pkg_macos.contains("Expected DMG bundle")
            && pkg_macos.contains("Expected macOS .app bundle"),
        "package-macos.sh must harden shell mode, clean output dirs, bundle licenses, and fail on missing bundles"
    );

    let release_yml = std::fs::read_to_string(repo_root.join(".github/workflows/release.yml"))
        .expect("read release.yml");
    assert!(
        release_yml.contains("package-linux:")
            && release_yml.contains("package-macos:")
            && release_yml.contains("verify-dry-run:")
            && release_yml
                .contains("needs: [preflight, package-windows, package-linux, package-macos]")
            && release_yml.contains("needs: [preflight, package-windows]")
            && release_yml.contains("sha256sum -c SHA256SUMS.txt"),
        "release.yml must dry-run all 3 OSes, publish Windows-only, and verify SHA256SUMS.txt"
    );
    assert!(
        ci_yml.contains("cargo build --workspace")
            && !ci_yml.contains("cargo check --workspace --all-targets"),
        "ci.yml must run full cargo build --workspace across Windows, Linux, and macOS"
    );
}

#[test]
fn release_workflow_enforces_dry_run_preflight_windows_only_publish_and_artifact_coverage() {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let release_yml = std::fs::read_to_string(repo_root.join(".github/workflows/release.yml"))
        .expect("read release.yml");

    // D46: dry_run defaults to true on manual workflow_dispatch and skips publishing.
    assert!(
        release_yml.contains("dry_run:")
            && release_yml.contains("type: boolean")
            && release_yml.contains("default: true"),
        "release.yml must define boolean dry_run input defaulting to true"
    );
    assert!(
        release_yml.contains("if: ${{ needs.preflight.outputs.dry_run == 'true' }}")
            && release_yml.contains("if: ${{ needs.preflight.outputs.dry_run == 'false' }}"),
        "release.yml must gate dry-run jobs and publish-release on preflight dry_run output"
    );

    // Preflight security & lint gates must run before packaging/publishing.
    for gate in [
        "preflight:",
        "npm audit --audit-level=moderate",
        "cargo fmt --all -- --check",
        "cargo clippy --workspace --all-targets -- -D warnings",
        "cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used",
        "cargo audit",
        "cargo deny check",
        "generate-third-party-licenses.py --check",
        "gh release view",
    ] {
        assert!(
            release_yml.contains(gate),
            "release.yml preflight must include '{gate}'"
        );
    }

    // Mutable build caches must not contaminate release binaries.
    assert!(
        !release_yml.contains("Swatinem/rust-cache"),
        "release.yml must not use mutable Swatinem/rust-cache"
    );
    assert!(
        !release_yml.contains("cache: npm"),
        "release.yml must not use mutable npm cache"
    );

    // Checksum manifest hashes emitted as outputs and verified after download-artifact.
    assert!(
        release_yml.contains("steps.final_outputs.outputs.version")
            && release_yml.contains("steps.final_outputs.outputs.tag"),
        "release.yml preflight must export tag and version from steps.final_outputs"
    );
    assert!(
        release_yml.contains("sha256sums_hash"),
        "release.yml must pass sha256sums_hash outputs across jobs"
    );
    assert!(
        release_yml.contains("Duplicate artifact:"),
        "release.yml must fail on duplicate artifact filenames when merging"
    );
    assert!(
        release_yml.contains("SpeedIA-${RELEASE_VERSION}-windows-x64-setup.exe")
            && release_yml.contains("SpeedIA-${RELEASE_VERSION}-windows-x64.msi")
            && release_yml.contains("SpeedIA-${RELEASE_VERSION}-windows-x64-portable.zip")
            && release_yml.contains("SpeedIA-${RELEASE_VERSION}-windows-x64-cli.zip")
            && release_yml.contains("SpeedIA-${RELEASE_VERSION}-linux-x64.AppImage")
            && release_yml.contains("SpeedIA-${RELEASE_VERSION}-linux-x64.deb")
            && release_yml.contains("SpeedIA-${RELEASE_VERSION}-linux-x64-portable.tar.gz")
            && release_yml.contains("SpeedIA-${RELEASE_VERSION}-linux-x64-cli.tar.gz")
            && release_yml.contains("SpeedIA-${RELEASE_VERSION}-macos-arm64.dmg")
            && release_yml.contains("SpeedIA-${RELEASE_VERSION}-macos-arm64-app.tar.gz")
            && release_yml.contains("SpeedIA-${RELEASE_VERSION}-macos-arm64-cli.tar.gz"),
        "release.yml must enforce exact expected artifact coverage"
    );
    // D45: publish-release must only download/publish Windows artifacts.
    let publish_section = release_yml
        .split("\n  publish-release:")
        .nth(1)
        .expect("publish-release section");
    assert!(
        publish_section.contains("windows-release-artifacts")
            && !publish_section.contains("linux-release-artifacts")
            && !publish_section.contains("macos-release-artifacts"),
        "publish-release must publish Windows artifacts only (D45)"
    );
}

#[test]
fn packaging_scripts_reject_version_fallback_preserve_backticks_and_drop_empty_deb_depends() {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let pkg_ps1 = std::fs::read_to_string(repo_root.join("scripts/package-windows.ps1"))
        .expect("read package-windows.ps1");
    let pkg_linux = std::fs::read_to_string(repo_root.join("scripts/package-linux.sh"))
        .expect("read package-linux.sh");
    let pkg_macos = std::fs::read_to_string(repo_root.join("scripts/package-macos.sh"))
        .expect("read package-macos.sh");
    let tauri_conf_raw = std::fs::read_to_string(repo_root.join("src-tauri/tauri.conf.json"))
        .expect("read tauri.conf.json");

    // No single-file fallbacks that could rename an older version's bundle.
    for (name, content) in [
        ("package-windows.ps1", pkg_ps1.as_str()),
        ("package-linux.sh", pkg_linux.as_str()),
        ("package-macos.sh", pkg_macos.as_str()),
    ] {
        for forbidden in [
            "$AllNsis",
            "$AllMsi",
            "all_appimages",
            "all_debs",
            "all_dmgs",
        ] {
            assert!(
                !content.contains(forbidden),
                "{name} must not contain insecure fallback '{forbidden}'"
            );
        }
        assert!(
            content.contains("tauri.conf.json"),
            "{name} must validate version against tauri.conf.json"
        );
    }

    // Windows portable README must use single-quoted literal here-string so backticks survive.
    assert!(
        pkg_ps1.contains("$PortableReadme = @'"),
        "package-windows.ps1 must use literal @' here-string for $PortableReadme"
    );
    assert!(
        pkg_ps1.contains("`portable.flag`") && pkg_ps1.contains("`SHA256SUMS.txt`"),
        "package-windows.ps1 must preserve backticks in README-PORTABLE.txt"
    );

    // Linux & macOS arg validation, permissions, and AppleDouble suppression.
    for (name, content) in [
        ("package-linux.sh", pkg_linux.as_str()),
        ("package-macos.sh", pkg_macos.as_str()),
    ] {
        assert!(
            content.contains("Missing value for $1"),
            "{name} must validate option values before shift 2"
        );
        assert!(
            content.contains("No bundles requested"),
            "{name} must reject empty --bundles"
        );
    }
    assert!(
        pkg_linux.contains("chmod 644") && pkg_linux.contains("--owner=0 --group=0"),
        "package-linux.sh must normalize permissions and tar owner/group"
    );
    assert!(
        pkg_macos.contains("COPYFILE_DISABLE=1")
            && pkg_macos.contains("--no-xattrs")
            && pkg_macos.contains("CFBundleShortVersionString"),
        "package-macos.sh must disable AppleDouble/xattrs and verify CFBundleShortVersionString"
    );

    // tauri.conf.json must not override Debian dependencies with an empty array.
    let tauri_conf: serde_json::Value =
        serde_json::from_str(&tauri_conf_raw).expect("parse tauri.conf.json");
    let deb_depends = tauri_conf
        .get("bundle")
        .and_then(|b| b.get("linux"))
        .and_then(|l| l.get("deb"))
        .and_then(|d| d.get("depends"));
    assert!(
        deb_depends.is_none(),
        "tauri.conf.json must omit bundle.linux.deb.depends instead of setting []"
    );
}

#[test]
fn documentation_matches_v020_decisions_and_security_contract() {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let read_doc = |rel: &str| {
        std::fs::read_to_string(repo_root.join(rel))
            .unwrap_or_else(|e| panic!("failed to read {rel}: {e}"))
    };

    let readme = read_doc("README.md");
    let readme_es = read_doc("README.es.md");
    let changelog = read_doc("CHANGELOG.md");
    let security = read_doc("SECURITY.md");
    let web_panel = read_doc("docs/WEB_PANEL.md");
    let getting_started = read_doc("docs/GETTING_STARTED.md");
    let manual_testing = read_doc("docs/manual-testing.md");
    let contributing = read_doc("CONTRIBUTING.md");

    // manual-testing.md must not instruct removed --accept flag.
    assert!(
        !manual_testing.contains("--accept"),
        "docs/manual-testing.md must not contain removed --accept flag"
    );
    assert!(
        manual_testing.contains("SpeedIA-0.2.0-windows-x64-portable.zip"),
        "docs/manual-testing.md must reference v0.2.0 portable zip"
    );

    // CONTRIBUTING.md reflects Ollama is implemented.
    assert!(
        !contributing.contains("later `Ollama`"),
        "CONTRIBUTING.md must not say Ollama is future work"
    );

    // SECURITY.md matches 302 Found, Ollama loopback, 409, and OS-neutral safety wording.
    assert!(
        security.contains("302 Found")
            && !security.contains("303 See Other")
            && security.contains("Ollama")
            && security.contains("409 Conflict")
            && !security.contains("Windows safety"),
        "SECURITY.md must reflect 302 Found, Ollama, 409 Conflict, and OS-neutral safety wording"
    );

    // docs/WEB_PANEL.md matches 302 Found, D40 start+stop 409, and OS-neutral safety wording.
    assert!(
        web_panel.contains("302 Found")
            && web_panel.contains("409 Conflict")
            && web_panel.contains("D40")
            && !web_panel.contains("Windows safety"),
        "docs/WEB_PANEL.md must reflect 302 Found, D40 start+stop 409, and OS-neutral safety wording"
    );

    // D45: Windows-only v0.2.0 releases; Linux and macOS marked experimental from source.
    for (name, doc) in [
        ("README.md", &readme),
        ("README.es.md", &readme_es),
        ("docs/GETTING_STARTED.md", &getting_started),
    ] {
        assert!(
            doc.contains("D45") && doc.contains("experimental"),
            "{name} must document D45 Windows-only v0.2.0 release and experimental Linux/macOS status"
        );
    }

    // CHANGELOG.md consolidates Stage 8 and Ollama under ## [0.2.0].
    let v020_section = changelog
        .split("## [0.2.0]")
        .nth(1)
        .and_then(|s| s.split("## [0.1.2]").next())
        .expect("CHANGELOG.md must contain ## [0.2.0] before ## [0.1.2]");
    assert!(
        v020_section.contains("Stage 8")
            && v020_section.contains("Ollama")
            && v020_section.contains("D45"),
        "CHANGELOG.md ## [0.2.0] must include Stage 8, Ollama, and D45"
    );
}

#[test]
fn third_party_licenses_are_bundled_and_unused_ui_dialog_plugin_is_removed() {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let licenses_path = repo_root.join("THIRD_PARTY_LICENSES.txt");
    assert!(
        licenses_path.is_file(),
        "THIRD_PARTY_LICENSES.txt must exist at repository root"
    );
    let licenses = std::fs::read_to_string(&licenses_path).expect("read THIRD_PARTY_LICENSES.txt");

    // All 5 runtime MPL-2.0 crates must be disclosed with MPL-2.0 source links (MPL-2.0 §3.3).
    for required_token in [
        "MPL-2.0",
        "option-ext",
        "cssparser",
        "cssparser-macros",
        "dtoa-short",
        "selectors",
        "Apache-2.0",
        "ISC",
        "BSD-3-Clause",
        "Unicode-3.0",
        "Zlib",
        "CDLA-Permissive-2.0",
    ] {
        assert!(
            licenses.contains(required_token),
            "THIRD_PARTY_LICENSES.txt must document '{required_token}'"
        );
    }

    let pkg_ps1 = std::fs::read_to_string(repo_root.join("scripts/package-windows.ps1"))
        .expect("read package-windows.ps1");
    assert!(
        pkg_ps1.contains("THIRD_PARTY_LICENSES.txt"),
        "package-windows.ps1 must bundle THIRD_PARTY_LICENSES.txt in portable ZIP"
    );

    let tauri_conf = std::fs::read_to_string(repo_root.join("src-tauri/tauri.conf.json"))
        .expect("read tauri.conf.json");
    assert!(
        tauri_conf.contains("THIRD_PARTY_LICENSES.txt"),
        "tauri.conf.json must include THIRD_PARTY_LICENSES.txt in bundle.resources"
    );

    let ui_pkg =
        std::fs::read_to_string(repo_root.join("ui/package.json")).expect("read ui/package.json");
    assert!(
        !ui_pkg.contains("@tauri-apps/plugin-dialog"),
        "unused @tauri-apps/plugin-dialog must be removed from ui/package.json"
    );

    let download_dir = repo_root.join("crates/speedia-engine/src/download");
    for entry in std::fs::read_dir(&download_dir).expect("read download dir") {
        let path = entry.expect("download dir entry").path();
        if path.extension().and_then(|s| s.to_str()) == Some("rs") {
            let content = std::fs::read_to_string(&path).expect("read download module");
            assert!(
                !content.contains("append_dir_all"),
                "{} must not invoke tar::Builder::append_dir_all (CVE-2026-70622)",
                path.display()
            );
        }
    }
}

#[test]
fn autotune_worker_synchronizes_bench_io_lock_with_clear_bench_cache() {
    let root = std::env::temp_dir().join(format!("speedia_v03_lock_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root);
    paths.ensure_dirs().expect("ensure dirs");

    let bin_dir = root.join("bin");
    std::fs::create_dir_all(&bin_dir).expect("create bin dir");
    let bench_name = if cfg!(target_os = "windows") {
        "llama-bench.exe"
    } else {
        "llama-bench"
    };
    let bench_bin = bin_dir.join(bench_name);
    let fake_bench_src = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("tests/fixtures/fake_llama_bench.rs");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
    let compile = std::process::Command::new(rustc)
        .arg(&fake_bench_src)
        .arg("-o")
        .arg(&bench_bin)
        .status()
        .expect("compile fake_llama_bench");
    assert!(compile.success(), "rustc failed on fake_llama_bench.rs");

    let server_bin = bin_dir.join(server_exe_name());
    std::fs::write(&server_bin, b"dummy").expect("write dummy server");

    let settings = EngineSettings {
        custom_binary_path: Some(server_bin),
        selected_engine_id: Some("custom:user".to_owned()),
        ..EngineSettings::default()
    };
    save_settings(&paths, &settings).expect("save settings");

    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("tests/fixtures/small_3b_q4_k_m.gguf");
    let model = read_model_info(&fixture).expect("read fixture model");
    let state = AppEngineState::with_platform(
        paths.clone(),
        Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
    );

    let mut stale_model = model.clone();
    stale_model.path = "stale_other_model.gguf".to_owned();
    let hw = collect_hardware_for_platform(state.platform.as_ref(), &state.paths, None);
    let stale_key = BenchCacheKey::build_full(
        &stale_model,
        Some("13091 (fakebench)"),
        &["Vulkan".to_owned()],
        &hw,
        false,
        Some(OptimizationGoal::Fast),
        None,
    );
    let stale_cfg = EngineConfig::new(&stale_model.path);
    let stale_meas = speedia_core::tuner::BenchMeasurement {
        pp_tokens_per_sec: 100.0,
        tg_tokens_per_sec: 20.0,
        pp_samples: vec![100.0],
        tg_samples: vec![20.0],
        repetitions: 1,
        n_prompt: 128,
        n_gen: 64,
        warmup_discarded: false,
        elapsed_ms: 5,
        throttling_detected: false,
        build_number: Some(13091),
        build_commit: None,
        backends: Some("Vulkan".to_owned()),
    };
    let stale_report = TunerReport {
        schema: speedia_core::tuner::TUNER_REPORT_SCHEMA_V2.to_owned(),
        cache_key: stale_key.clone(),
        cache_key_digest: stale_key.digest(),
        from_cache: false,
        completed: true,
        budget_exhausted: false,
        steps_done: None,
        steps_total: None,
        saved_to_cache: true,
        selected_goal: OptimizationGoal::Fast,
        model_name: "stale".to_owned(),
        quantization: "Q4_K_M".to_owned(),
        engine_version: Some("13091 (fakebench)".to_owned()),
        power_state: hw.power.as_option().copied(),
        extended_thermal_test: false,
        throttling_detected: false,
        elapsed_ms: 5,
        defaults_config: None,
        defaults_pp_tps: None,
        defaults_tg_tps: None,
        baseline_config: stale_cfg.clone(),
        baseline_pp_tps: 100.0,
        baseline_tg_tps: 20.0,
        chosen_config: stale_cfg.clone(),
        chosen_pp_tps: 100.0,
        chosen_tg_tps: 20.0,
        tg_improvement_percent: 0.0,
        pp_improvement_percent: 0.0,
        tg_delta_vs_defaults_percent: None,
        pp_delta_vs_defaults_percent: None,
        tg_delta_vs_heuristic_percent: 0.0,
        pp_delta_vs_heuristic_percent: 0.0,
        defaults_were_already_best: false,
        heuristic_was_already_best: true,
        profiles: speedia_core::tuner::generate_three_profiles(
            &hw,
            &stale_model,
            None,
            Some("13091 (fakebench)"),
            &stale_cfg,
            &stale_meas,
            &[],
        ),
        trials: Vec::new(),
        alternatives: Vec::new(),
        warnings: Vec::new(),
    };
    // 1. Seed a cache hit for `fixture` and hold `state.bench_io_lock`: the worker MUST wait
    //    on `bench_io_lock` before reading `bench_cache.json` instead of bypassing it.
    let hit_opts = TunerOptions {
        time_budget_secs: 60,
        ..TunerOptions::default()
    };
    let hit_workload = speedia_core::tuner::BenchWorkload::for_hardware(&hw, &hit_opts);
    let hit_key = BenchCacheKey::build_full(
        &model,
        Some("13091 (fakebench)"),
        &["Vulkan".to_owned()],
        &hw,
        false,
        Some(OptimizationGoal::Fast),
        Some(&hit_workload),
    );
    let hit_cfg = EngineConfig::new(&model.path);
    let hit_report = TunerReport {
        schema: speedia_core::tuner::TUNER_REPORT_SCHEMA_V2.to_owned(),
        cache_key: hit_key.clone(),
        cache_key_digest: hit_key.digest(),
        from_cache: false,
        completed: true,
        budget_exhausted: false,
        steps_done: None,
        steps_total: None,
        saved_to_cache: true,
        selected_goal: OptimizationGoal::Fast,
        model_name: "small".to_owned(),
        quantization: "Q4_K_M".to_owned(),
        engine_version: Some("13091 (fakebench)".to_owned()),
        power_state: hw.power.as_option().copied(),
        extended_thermal_test: false,
        throttling_detected: false,
        elapsed_ms: 5,
        defaults_config: None,
        defaults_pp_tps: None,
        defaults_tg_tps: None,
        baseline_config: hit_cfg.clone(),
        baseline_pp_tps: 100.0,
        baseline_tg_tps: 20.0,
        chosen_config: hit_cfg.clone(),
        chosen_pp_tps: 100.0,
        chosen_tg_tps: 20.0,
        tg_improvement_percent: 0.0,
        pp_improvement_percent: 0.0,
        tg_delta_vs_defaults_percent: None,
        pp_delta_vs_defaults_percent: None,
        tg_delta_vs_heuristic_percent: 0.0,
        pp_delta_vs_heuristic_percent: 0.0,
        defaults_were_already_best: false,
        heuristic_was_already_best: true,
        profiles: speedia_core::tuner::generate_three_profiles(
            &hw,
            &model,
            None,
            Some("13091 (fakebench)"),
            &hit_cfg,
            &stale_meas,
            &[],
        ),
        trials: Vec::new(),
        alternatives: Vec::new(),
        warnings: Vec::new(),
    };
    let mut hit_store = BenchCacheStore::new();
    hit_store.upsert(hit_key, hit_report);
    hit_store
        .save_to_path(&paths.bench_cache_path())
        .expect("save hit cache");

    let io_guard = lock_unpoisoned(&state.bench_io_lock);
    let (tx, rx) = std::sync::mpsc::channel();
    let state_hit = state.clone();
    let fixture_hit = fixture.clone();
    let hit_handle = std::thread::spawn(move || {
        let cancel = Arc::new(AtomicBool::new(false));
        let res = run_autotune_worker_core(&state_hit, &fixture_hit, hit_opts, cancel, |_| {});
        let _ = tx.send(res);
    });

    assert!(
        matches!(
            rx.recv_timeout(std::time::Duration::from_millis(2500)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ),
        "autotune worker must block on state.bench_io_lock instead of bypassing it"
    );
    drop(io_guard);
    let hit_outcome = rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("worker completes once bench_io_lock is released")
        .expect("hit ok");
    hit_handle.join().expect("join hit worker");
    assert!(matches!(
        hit_outcome,
        TunerOutcome::Completed(ref rep) if rep.from_cache
    ));

    // 2. Seed a stale cache entry, run autotune, and invoke `clear_bench_cache_for_state`
    //    mid-run: `bench_io_lock` must NOT be held across `llama-bench` and stale entries
    //    must NOT be reintroduced when the worker persists the new result.
    let mut cache_store = BenchCacheStore::new();
    cache_store.upsert(stale_key.clone(), stale_report);
    cache_store
        .save_to_path(&paths.bench_cache_path())
        .expect("save stale cache");

    let cleared_mid_run = Arc::new(AtomicBool::new(false));
    let cleared_flag = Arc::clone(&cleared_mid_run);
    let state_worker = state.clone();
    let fixture_worker = fixture.clone();
    let handle = std::thread::spawn(move || {
        let cancel = Arc::new(AtomicBool::new(false));
        run_autotune_worker_core(
            &state_worker,
            &fixture_worker,
            TunerOptions {
                time_budget_secs: 60,
                ..TunerOptions::default()
            },
            cancel,
            |ev| {
                if ev.phase == speedia_core::tuner::TunerStep::Baseline
                    && !cleared_flag.swap(true, Ordering::SeqCst)
                {
                    assert!(
                        state_worker.bench_io_lock.try_lock().is_ok(),
                        "bench_io_lock must not be held during llama-bench progress callbacks"
                    );
                    clear_bench_cache_for_state(&state_worker)
                        .expect("clear_bench_cache_for_state succeeds mid-run");
                }
            },
        )
    });

    let outcome = handle
        .join()
        .expect("join autotune worker")
        .expect("autotune ok");
    assert!(matches!(outcome, TunerOutcome::Completed(_)));
    assert!(cleared_mid_run.load(Ordering::SeqCst));

    let (final_store, warn) = BenchCacheStore::load_or_quarantine(&paths.bench_cache_path());
    assert!(warn.is_none());
    assert!(
        final_store.find(&stale_key).is_none(),
        "entries cleared via clear_bench_cache mid-run must not be reintroduced"
    );
    assert_eq!(final_store.entries.len(), 1);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn cache_and_checkpoint_lookups_hit_when_llama_bench_differs_from_llama_server() {
    let root = std::env::temp_dir().join(format!("speedia_v04_probe_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root);
    paths.ensure_dirs().expect("ensure dirs");

    let bin_dir = root.join("bin");
    std::fs::create_dir_all(&bin_dir).expect("create bin dir");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());

    // Compile fake_llama_bench.rs (reports version "13091 (fakebench)" and backend "Vulkan").
    let bench_name = if cfg!(target_os = "windows") {
        "llama-bench.exe"
    } else {
        "llama-bench"
    };
    let bench_bin = bin_dir.join(bench_name);
    let fake_bench_src = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("tests/fixtures/fake_llama_bench.rs");
    let status_bench = std::process::Command::new(&rustc)
        .arg(&fake_bench_src)
        .arg("-o")
        .arg(&bench_bin)
        .status()
        .expect("compile fake_llama_bench");
    assert!(
        status_bench.success(),
        "rustc failed on fake_llama_bench.rs"
    );

    // Compile a minimal divergent llama-server (reports version "99999 (srv)" and CPU-only).
    let server_src = root.join("divergent_server.rs");
    std::fs::write(
        &server_src,
        r#"
fn main() {
let args: Vec<String> = std::env::args().collect();
if args.iter().any(|a| a == "--version") {
    println!("version: 99999 (srv)");
} else if args.iter().any(|a| a == "--help" || a == "-h") {
    println!("usage: llama-server [options]\n  -t, --threads N\n  -ngl, --gpu-layers N\n  -b, --batch-size N\n  -ub, --ubatch-size N\n  -fa, --flash-attn [on|off|auto]\n  -ctk, --cache-type-k T\n  -ctv, --cache-type-v T");
}
}
"#,
    )
    .expect("write divergent server source");
    let server_bin = bin_dir.join(server_exe_name());
    let status_srv = std::process::Command::new(&rustc)
        .arg(&server_src)
        .arg("-o")
        .arg(&server_bin)
        .status()
        .expect("compile divergent_server");
    assert!(status_srv.success(), "rustc failed on divergent_server.rs");

    let settings = EngineSettings {
        custom_binary_path: Some(server_bin.clone()),
        selected_engine_id: Some("custom:user".to_owned()),
        ..EngineSettings::default()
    };
    save_settings(&paths, &settings).expect("save settings");

    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("tests/fixtures/small_3b_q4_k_m.gguf");
    let state = AppEngineState::with_platform(
        paths.clone(),
        Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
    );

    // Run autotune so `bench_cache.json` stores llama-bench's version ("13091 (fakebench)")
    // and backends (["Vulkan"]), differing from llama-server ("99999 (srv)" / ["cpu"]).
    let cancel = Arc::new(AtomicBool::new(false));
    let outcome = run_autotune_worker_core(
        &state,
        &fixture,
        TunerOptions {
            time_budget_secs: 60,
            ..TunerOptions::default()
        },
        cancel,
        |_| {},
    )
    .expect("autotune succeeds");
    let TunerOutcome::Completed(rep) = outcome else {
        panic!("expected completion");
    };

    // 1. Profile catalog must hydrate from bench_cache despite server/bench divergence.
    let catalog =
        build_profile_catalog_for_state(&state, Some(&fixture), None).expect("catalog succeeds");
    let fast_profile = &catalog.profiles[0].profile;
    assert!(
        fast_profile.bench_result.is_some(),
        "profile catalog must hit bench_cache using llama-bench probe metadata"
    );
    assert_eq!(fast_profile.config.threads, rep.chosen_config.threads);

    // 2. Profile launch resolution must resolve the tuned config instead of heuristics.
    let launch_cfg = resolve_profile_launch_config(
        &state,
        speedia_core::profile::BUILTIN_PROFILE_FAST_ID,
        &fixture,
        &server_bin,
    )
    .expect("resolve launch config");
    assert_eq!(launch_cfg.threads, rep.chosen_config.threads);
    assert_eq!(launch_cfg.batch_size, rep.chosen_config.batch_size);

    // 3. Tuner status must detect cached_report_available=true AND report checkpoint.compatible=true
    //    even when the checkpoint was created with allow_kv_quality_loss=true.
    let model = read_model_info(&fixture).expect("read fixture model");
    let hw =
        collect_hardware_for_platform(state.platform.as_ref(), &state.paths, Some(&server_bin));
    let cp_key = BenchCacheKey::build_full(
        &model,
        Some("13091 (fakebench)"),
        &["Vulkan".to_owned()],
        &hw,
        true,
        Some(OptimizationGoal::Fast),
        None,
    );
    let cp = TunerCheckpoint {
        schema: speedia_core::tuner::TUNER_CHECKPOINT_SCHEMA_V2.to_owned(),
        cache_key: cp_key,
        model_path: model.path.clone(),
        binary_path: bench_bin.to_string_lossy().into_owned(),
        options: TunerOptions {
            allow_kv_quality_loss: true,
            ..TunerOptions::default()
        },
        created_at_unix_ms: 1,
        updated_at_unix_ms: 2,
        elapsed_ms: 100,
        defaults_attempted: true,
        seed_attempted: false,
        defaults_config: None,
        defaults_measurement: None,
        baseline_config: Some(rep.baseline_config.clone()),
        baseline_measurement: None,
        current_best_config: Some(rep.chosen_config.clone()),
        current_best_measurement: None,
        current_step_index: 2,
        step3_batch_done: false,
        completed_trials: Vec::new(),
        tested_signatures: Vec::new(),
        oom_ngl_ceiling: None,
        last_ok_ngl: None,
        warnings: Vec::new(),
    };
    cp.save_to_path(&paths.tuner_checkpoint_path())
        .expect("save checkpoint");

    let tuner_snap = build_tuner_status_snapshot(&state, Some(&fixture), None);
    assert!(
        tuner_snap.cached_report_available,
        "tuner status must hit cached report using llama-bench metadata"
    );
    assert!(
        tuner_snap
            .checkpoint
            .as_ref()
            .is_some_and(|summary| summary.compatible),
        "checkpoint created with allow_kv_quality_loss=true must report compatible=true"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn preview_engine_command_succeeds_for_tiny_context_and_minimal_memory_builtin_profiles() {
    let root = std::env::temp_dir().join(format!("speedia_v06_preview_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root);
    paths.ensure_dirs().expect("ensure dirs");
    let state = AppEngineState::with_platform(
        paths.clone(),
        Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
    );

    let mut hw = collect_hardware_for_platform(state.platform.as_ref(), &state.paths, None);
    hw.ram.total_bytes = speedia_core::hardware::Detected::known(8 * 1024 * 1024 * 1024);
    hw.ram.available_bytes = speedia_core::hardware::Detected::known(4 * 1024 * 1024 * 1024);

    let tiny_model = speedia_core::gguf::ModelInfo {
        schema: speedia_core::gguf::MODEL_SCHEMA_V1.to_owned(),
        path: "demo_tiny.gguf".to_owned(),
        file_size_bytes: 512 * 1024 * 1024,
        fast_hash: "tiny123".to_owned(),
        metadata: speedia_core::gguf::GgufMetadata {
            version: 3,
            tensor_count: 10,
            metadata_kv_count: 5,
            architecture: "llama".to_owned(),
            name: Some("TinyCtx".to_owned()),
            size_label: None,
            general_type: None,
            file_type: Some(15),
            quantization: speedia_core::gguf::QuantizationType::Q4KM,
            quantization_version: Some(2),
            n_layer: 32,
            n_embd: 4096,
            n_head: 32,
            n_head_kv: 8,
            key_length: Some(128),
            value_length: Some(128),
            context_length: 64,
            sliding_window: None,
            expert_count: None,
            expert_used_count: None,
            split_count: None,
            split_no: None,
        },
        split_files_found: None,
        split_files_missing: None,
    };
    let mut tight_model = tiny_model.clone();
    tight_model.file_size_bytes = 3_215_000_000;
    tight_model.metadata.context_length = 8192;

    for model in [&tiny_model, &tight_model] {
        for resolved in speedia_core::profile::resolve_builtin_profiles(
            &hw,
            Some(model),
            None,
            "127.0.0.1",
            8080,
        ) {
            resolved
                .profile
                .config
                .validate()
                .expect("builtin profile config validates");
            preview_command_for_state(&state, None, &resolved.profile.config)
                .expect("preview_command_for_state succeeds");
        }
    }

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn startup_state_prepares_and_hardens_data_directories() {
    let root =
        std::env::temp_dir().join(format!("speedia_v11_startup_dirs_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root);

    let _state = AppEngineState::with_platform(
        paths.clone(),
        Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
    );

    for dir in [
        &paths.config_dir,
        &paths.cache_dir,
        &paths.logs_dir,
        &paths.engines_dir,
    ] {
        assert!(
            dir.is_dir(),
            "startup must create SpeedIA dir '{}'",
            dir.display()
        );
        #[cfg(target_os = "windows")]
        assert!(
            speedia_engine::paths::has_protected_windows_dacl(dir).expect("inspect Windows DACL"),
            "startup dir '{}' must have SE_DACL_PROTECTED owner-only ACL",
            dir.display()
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir)
                .expect("dir meta")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o700);
        }
    }

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn accept_managed_engine_serializes_with_download_lock() {
    let root = std::env::temp_dir().join(format!("speedia_v12_lock_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root);

    let state = AppEngineState::with_platform(
        paths.clone(),
        Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
    );

    let make_entry = |id: &str, accepted: bool| InstalledEngineEntry {
        id: id.to_owned(),
        tag: id.to_owned(),
        backend: speedia_engine::EngineBackend::Cpu,
        backend_detail: "cpu".to_owned(),
        asset_name: format!("{id}.zip"),
        install_dir: paths.engines_dir.join(id),
        binary_path: paths.engines_dir.join(id).join(server_exe_name()),
        sha256: "a".repeat(64),
        sha256_verified: true,
        companion_asset_name: None,
        companion_sha256: None,
        size_bytes: 1024,
        accepted_by_user: accepted,
        installed_at_unix: 100,
    };

    let mut initial = speedia_engine::InstalledEngineManifest::default();
    initial.entries.push(make_entry("managed:b5001:cpu", false));
    speedia_engine::save_installed_manifest(&paths, &initial).expect("save manifest A");

    let (locked_tx, locked_rx) = std::sync::mpsc::channel();
    let released = Arc::new(AtomicBool::new(false));
    let worker_state = state.clone();
    let worker_released = Arc::clone(&released);
    let worker_entry_b = make_entry("managed:b5002:cpu", false);

    let handle = std::thread::spawn(move || {
        let _dl_guard = lock_unpoisoned(&worker_state.download_lock);
        locked_tx.send(()).expect("signal locked");
        std::thread::sleep(Duration::from_millis(60));
        let mut m =
            speedia_engine::load_installed_manifest(&worker_state.paths).expect("reload manifest");
        m.entries.push(worker_entry_b);
        speedia_engine::save_installed_manifest(&worker_state.paths, &m).expect("save manifest B");
        worker_released.store(true, Ordering::SeqCst);
    });

    locked_rx.recv().expect("worker acquired download_lock");
    let accepted = accept_managed_engine_for_state(&state, "managed:b5001:cpu")
        .expect("accept managed engine");
    assert!(
        released.load(Ordering::SeqCst),
        "accept_managed_engine must wait until download_lock is released"
    );
    handle.join().expect("join download worker");
    assert!(accepted.accepted_by_user);

    let final_manifest =
        speedia_engine::load_installed_manifest(&paths).expect("load final manifest");
    assert_eq!(
        final_manifest.entries.len(),
        2,
        "manifest update from download thread must not be lost: {final_manifest:?}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn startup_continues_with_warning_on_unexpected_owner_and_never_exits() {
    let root = std::env::temp_dir().join(format!("speedia_w01_startup_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root);

    let mut fatal_errors: Vec<(String, String)> = Vec::new();
    let foreign_sid = "S-1-5-21-555555-666666-777777-1002";
    let ensure_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let ensure_calls_ref = Arc::clone(&ensure_calls);

    let state = prepare_startup_state_with_hooks(
        || Ok(paths.clone()),
        |p| {
            ensure_calls_ref.fetch_add(1, Ordering::SeqCst);
            #[cfg(target_os = "windows")]
            {
                p.ensure_dirs_with_warnings_using_owner_query(|_| Ok(foreign_sid.to_owned()))
            }
            #[cfg(not(target_os = "windows"))]
            {
                p.ensure_dirs()?;
                Ok(vec![format!(
                    "SpeedIA data directory '{}' is owned by unexpected SID '{foreign_sid}'",
                    p.config_dir.display()
                )])
            }
        },
        Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
        |title, msg| fatal_errors.push((title.to_owned(), msg.to_owned())),
    );

    let state = state.expect("Decision D9: unexpected owner must allow startup to continue");
    assert_eq!(
        ensure_calls.load(Ordering::SeqCst),
        1,
        "startup must prepare data directories exactly once"
    );
    assert!(
        fatal_errors.is_empty(),
        "unexpected owner must not trigger fatal startup error/exit: {fatal_errors:?}"
    );
    let safety_snap = state.system_guard.snapshot();
    assert!(
        safety_snap.runtime_warnings.iter().any(|w| {
            w.code == SafetyWarningCode::DirectoryPermissionsFailed
                && w.message.contains(&paths.config_dir.display().to_string())
                && w.message.contains(foreign_sid)
        }),
        "safety snapshot must expose DirectoryPermissionsFailed warning for UI banner"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn startup_shows_visible_fatal_error_for_unwritable_data_directory() {
    let root = std::env::temp_dir().join(format!("speedia_w01_unwritable_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create temp root");
    let bad_paths = SpeediaPaths::from_base_dir(&root);
    // Occupy config_dir with a regular file so SpeedIA cannot create/write the directory.
    std::fs::write(&bad_paths.config_dir, b"blocking file").expect("write blocking file");

    let mut fatal_errors: Vec<(String, String)> = Vec::new();
    let state = prepare_startup_state_with_hooks(
        || Ok(bad_paths.clone()),
        SpeediaPaths::ensure_dirs_with_warnings,
        Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
        |title, msg| fatal_errors.push((title.to_owned(), msg.to_owned())),
    );

    assert!(
        state.is_none(),
        "uncreatable/unwritable data directory must abort startup"
    );
    assert_eq!(
        fatal_errors.len(),
        1,
        "fatal startup failure must invoke visible error handler instead of silent exit"
    );
    let (title, body) = &fatal_errors[0];
    assert!(
        title.contains("SpeedIA"),
        "unexpected dialog title: {title}"
    );
    assert!(
        body.contains(&bad_paths.config_dir.display().to_string()),
        "fatal error message must include failing directory path: {body}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn startup_invokes_ensure_dirs_only_once_and_does_not_duplicate_warnings() {
    let root = std::env::temp_dir().join(format!("speedia_w03_once_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root);

    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let calls_ref = Arc::clone(&calls);
    let state = prepare_startup_state_with_hooks(
        || Ok(paths.clone()),
        |p| {
            calls_ref.fetch_add(1, Ordering::SeqCst);
            let mut warnings = p.ensure_dirs_with_warnings()?;
            warnings.push("single-pass-dir-warning".to_owned());
            Ok(warnings)
        },
        Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
        |_, _| panic!("unexpected fatal error"),
    )
    .expect("startup succeeds");

    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let matching = state
        .system_guard
        .snapshot()
        .runtime_warnings
        .into_iter()
        .filter(|w| w.message == "single-pass-dir-warning")
        .count();
    assert_eq!(
        matching, 1,
        "directory warning must be recorded once without redundant ensure_dirs pass"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn resume_with_allow_kv_quality_loss_checkpoint_preserves_progress_when_ui_sends_false() {
    let root = std::env::temp_dir().join(format!("speedia_w02_resume_{}", std::process::id()));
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
        .join("tests/fixtures/fake_llama_bench.rs");
    let status_bench = std::process::Command::new(&rustc)
        .arg(&fake_bench_src)
        .arg("-o")
        .arg(&bench_bin)
        .status()
        .expect("compile fake_llama_bench");
    assert!(
        status_bench.success(),
        "rustc failed on fake_llama_bench.rs"
    );

    let server_src = root.join("minimal_server.rs");
    std::fs::write(
        &server_src,
        r#"
fn main() {
let args: Vec<String> = std::env::args().collect();
if args.iter().any(|a| a == "--version") {
    println!("version: 13091 (fakebench)");
} else if args.iter().any(|a| a == "--help" || a == "-h") {
    println!("usage: llama-server [options]\n  -t, --threads N\n  -ngl, --gpu-layers N\n  -b, --batch-size N\n  -ub, --ubatch-size N\n  -fa, --flash-attn [on|off|auto]\n  -ctk, --cache-type-k T\n  -ctv, --cache-type-v T");
}
}
"#,
    )
    .expect("write minimal server");
    let server_bin = bin_dir.join(server_exe_name());
    let status_srv = std::process::Command::new(&rustc)
        .arg(&server_src)
        .arg("-o")
        .arg(&server_bin)
        .status()
        .expect("compile minimal server");
    assert!(status_srv.success(), "rustc failed on minimal_server.rs");

    let settings = EngineSettings {
        custom_binary_path: Some(server_bin),
        selected_engine_id: Some("custom:user".to_owned()),
        ..EngineSettings::default()
    };
    save_settings(&paths, &settings).expect("save settings");

    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("tests/fixtures/small_3b_q4_k_m.gguf");
    let state = AppEngineState::with_platform(
        paths.clone(),
        Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
    );

    // 1. Run autotune with allow_kv_quality_loss=true and extended_thermal_test=true,
    //    then cancel after 2 trials so a real checkpoint is persisted on disk.
    let cancel_first = Arc::new(AtomicBool::new(false));
    let cancel_trigger = Arc::clone(&cancel_first);
    let first_opts = TunerStartOptions {
        time_budget_secs: Some(900),
        time_budget_explicit: Some(true),
        allow_kv_quality_loss: Some(true),
        force_rerun: Some(false),
        resume: Some(false),
        extended_thermal_test: Some(true),
        seed_config: None,
        seed_label: None,
    };
    let (_, first_outcome) = run_autotune_from_start_options(
        &state,
        &fixture,
        OptimizationGoal::LongContext,
        &first_opts,
        900,
        cancel_first,
        move |ev| {
            if ev.completed_trials >= 2 {
                cancel_trigger.store(true, Ordering::SeqCst);
            }
        },
    );
    let TunerOutcome::Cancelled { checkpoint } =
        first_outcome.expect("first autotune cancels cleanly")
    else {
        panic!("expected cancelled outcome with saved checkpoint");
    };
    assert!(
        checkpoint.completed_trials.len() >= 2,
        "expected at least 2 saved trials in checkpoint"
    );
    assert!(checkpoint.options.allow_kv_quality_loss);
    assert!(checkpoint.options.extended_thermal_test);

    // 2. Reload tuner status (simulating app restart or Simple<->Advanced mode switch)
    //    and verify checkpoint summary exposes cp.options cleanly.
    let snap = build_tuner_status_snapshot(&state, Some(&fixture), None);
    let summary = snap.checkpoint.expect("checkpoint summary present");
    assert!(summary.compatible, "checkpoint must be compatible");
    assert_eq!(summary.options.goal, OptimizationGoal::LongContext);
    assert_eq!(summary.options.time_budget_secs, 900);
    assert!(summary.options.allow_kv_quality_loss);
    assert!(summary.options.extended_thermal_test);

    // 3. Resume passing default UI options (allow_kv_quality_loss=false, extended_thermal=false,
    //    goal=Fast). Backend must inherit cp.options and actually resume without discarding progress.
    let resume_opts = TunerStartOptions {
        time_budget_secs: Some(600),
        time_budget_explicit: Some(false),
        allow_kv_quality_loss: Some(false),
        force_rerun: Some(false),
        resume: Some(true),
        extended_thermal_test: Some(false),
        seed_config: None,
        seed_label: None,
    };
    let mut saw_resumed_event = false;
    let (effective_goal, resumed_outcome) = run_autotune_from_start_options(
        &state,
        &fixture,
        OptimizationGoal::Fast,
        &resume_opts,
        600,
        Arc::new(AtomicBool::new(false)),
        |ev| {
            if ev.resumed_from_checkpoint {
                saw_resumed_event = true;
            }
        },
    );
    assert_eq!(effective_goal, OptimizationGoal::LongContext);
    let TunerOutcome::Completed(report) = resumed_outcome.expect("resumed autotune completes")
    else {
        panic!("expected completed report on resume");
    };
    assert!(
        saw_resumed_event,
        "resuming must emit resumed_from_checkpoint=true instead of starting from scratch"
    );
    assert!(
        !report
            .warnings
            .iter()
            .any(|w| w.contains("Ignored incompatible tuner checkpoint")),
        "checkpoint must not be discarded as incompatible: {:?}",
        report.warnings
    );
    assert!(report.cache_key.allow_kv_quality_loss);
    assert!(report.extended_thermal_test);
    assert_eq!(report.selected_goal, OptimizationGoal::LongContext);
    assert!(
        report.trials.len() >= checkpoint.completed_trials.len(),
        "report must retain saved checkpoint trials"
    );
    for (idx, saved_trial) in checkpoint.completed_trials.iter().enumerate() {
        assert_eq!(
            report.trials[idx].candidate_label, saved_trial.candidate_label,
            "saved trial {idx} must be preserved without re-running from trial 0"
        );
    }

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn model_explorer_folders_validation_scan_and_remove_work_safely() {
    let root =
        std::env::temp_dir().join(format!("speedia_tauri_models_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root);
    paths.ensure_dirs().expect("ensure dirs");

    let state = AppEngineState::with_platform(
        paths.clone(),
        Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
    );

    // UNC folder must be rejected
    assert!(add_model_folder_for_state(&state, Path::new(r"\\server\share\models")).is_err());

    // Add repo fixtures directory and scan
    let fixtures_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("tests")
        .join("fixtures");
    let scan = add_model_folder_for_state(&state, &fixtures_dir).expect("add fixtures folder");
    assert_eq!(scan.folders.len(), 1);
    assert!(
        scan.models.len() >= 4,
        "expected all 4 GGUF fixtures, got {}",
        scan.models.len()
    );
    assert!(paths.model_scan_cache_path().is_file());

    // Adding duplicate folder does not create duplicate entries
    let dup_scan = add_model_folder_for_state(&state, &fixtures_dir).expect("add duplicate");
    assert_eq!(dup_scan.folders.len(), 1);

    // Removing a non-configured arbitrary path does not remove the configured folder
    let unchanged =
        remove_model_folder_for_state(&state, r"C:\NotConfigured\Folder").expect("remove unknown");
    assert_eq!(unchanged.folders.len(), 1);

    // Removing the configured folder clears it cleanly
    let after_remove = remove_model_folder_for_state(&state, &fixtures_dir.to_string_lossy())
        .expect("remove fixtures folder");
    assert!(after_remove.folders.is_empty());
    assert!(after_remove.models.is_empty());

    // Telemetry sampler must have performed zero polls while panel closed & engine stopped
    assert_eq!(state.telemetry.sample_count(), 0);
    state.telemetry.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn e6_01_newer_schema_state_files_stay_untouched_and_operate_in_memory_with_notices() {
    let root = std::env::temp_dir().join(format!("speedia_e6_01_tauri_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root);
    paths.ensure_dirs().expect("ensure dirs");

    let engine_v99 = br#"{"schema":"speedia.engine_settings.v99","future":true}"#;
    let profiles_v99 = br#"{"schema":"speedia.profile_store.v99","future":true}"#;
    let bench_v99 = br#"{"schema":"speedia.bench_cache.v99","future":true}"#;
    let cp_v99 = br#"{"schema":"speedia.tuner_checkpoint.v99","future":true}"#;
    let scan_v99 = br#"{"schema":"speedia.model_scan_cache.v99","future":true}"#;

    std::fs::write(paths.engine_settings_path(), engine_v99).expect("write engine v99");
    std::fs::write(paths.profiles_path(), profiles_v99).expect("write profiles v99");
    std::fs::write(paths.bench_cache_path(), bench_v99).expect("write bench v99");
    std::fs::write(paths.tuner_checkpoint_path(), cp_v99).expect("write cp v99");
    std::fs::write(paths.model_scan_cache_path(), scan_v99).expect("write scan v99");

    let state = AppEngineState::with_platform(
        paths.clone(),
        Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
    );

    // Trigger loads & in-memory writes across all five stores.
    let fixtures_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("tests")
        .join("fixtures");
    let scan = add_model_folder_for_state(&state, &fixtures_dir)
        .expect("adding folder must work in memory when engine.json/scan cache are v99");
    assert_eq!(scan.folders.len(), 1);
    assert!(scan.models.len() >= 4);

    let catalog = build_profile_catalog_for_state(&state, None, None)
        .expect("built-in profiles must still load when profiles.json is v99");
    assert_eq!(catalog.profiles.len(), 3);
    let mut mem_profiles = state.load_profiles_checked();
    mem_profiles.active_profile_id =
        speedia_core::profile::BUILTIN_PROFILE_LIGHTWEIGHT_ID.to_owned();
    state
        .save_profiles_checked(&mem_profiles)
        .expect("in-memory profile save succeeds without overwriting v99");
    assert_eq!(
        state.load_profiles_checked().active_profile_id,
        speedia_core::profile::BUILTIN_PROFILE_LIGHTWEIGHT_ID
    );

    let _tuner_snap = build_tuner_status_snapshot(&state, None, None);
    let _ = clear_bench_cache_for_state(&state).expect("in-memory cache clear succeeds");
    let _ = clear_tuner_checkpoint_for_state(&state).expect("checkpoint clear must not delete v99");

    // All five files on disk MUST remain byte-for-byte intact and unquarantined.
    assert_eq!(
        std::fs::read(paths.engine_settings_path()).expect("read engine v99"),
        engine_v99
    );
    assert_eq!(
        std::fs::read(paths.profiles_path()).expect("read profiles v99"),
        profiles_v99
    );
    assert_eq!(
        std::fs::read(paths.bench_cache_path()).expect("read bench v99"),
        bench_v99
    );
    assert_eq!(
        std::fs::read(paths.tuner_checkpoint_path()).expect("read cp v99"),
        cp_v99
    );
    assert_eq!(
        std::fs::read(paths.model_scan_cache_path()).expect("read scan v99"),
        scan_v99
    );

    // Notices were recorded for all five stores.
    let notices = state.quarantine_notices();
    for expected_file in [
        "engine.json",
        "profiles.json",
        "bench_cache.json",
        "tuner_checkpoint.json",
        "model_scan_cache.json",
    ] {
        assert!(
            notices
                .iter()
                .any(|n| n.contains(expected_file) && n.contains("newer version")),
            "expected newer-schema notice for {expected_file}, got: {notices:?}"
        );
    }

    // No *.corrupt.*.bak files were created.
    for dir in [&paths.config_dir, &paths.cache_dir] {
        let corrupt: Vec<String> = std::fs::read_dir(dir)
            .expect("read dir")
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".corrupt."))
            .collect();
        assert!(
            corrupt.is_empty(),
            "must never quarantine newer-schema files in {}: {corrupt:?}",
            dir.display()
        );
    }

    state.telemetry.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn stage8_ollama_engine_kind_and_command_preview_enforce_loopback() {
    let root = std::env::temp_dir().join(format!(
        "speedia_stage8_ollama_tauri_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root);
    paths.ensure_dirs().expect("ensure dirs");

    let state = AppEngineState::with_platform(
        paths.clone(),
        Arc::new(speedia_platform::MockPlatform::linux_with_performance()),
    );

    let list = set_engine_kind_for_state(&state, EngineKind::Ollama).expect("set ollama kind");
    assert_eq!(list.settings.active_engine_kind, EngineKind::Ollama);
    assert_eq!(list.ollama.port, DEFAULT_OLLAMA_PORT);

    let cfg = EngineConfig {
        host: DEFAULT_HOST.to_owned(),
        port: 11435,
        ctx_size: Some(8192),
        flash_attn: Some(speedia_core::engine_config::FlashAttnMode::On),
        cache_type_k: Some(KvCacheType::Q8_0),
        cache_type_v: Some(KvCacheType::Q8_0),
        mlock: true,
        ..EngineConfig::default()
    };
    let preview = preview_ollama_command_for_state(&state, &cfg, Some("qwen2.5:3b"), Some(180))
        .expect("preview ollama command");
    assert!(
        preview
            .env_vars
            .contains(&("OLLAMA_HOST".to_owned(), "127.0.0.1:11435".to_owned()))
    );
    assert!(
        preview
            .env_vars
            .contains(&("OLLAMA_CONTEXT_LENGTH".to_owned(), "8192".to_owned()))
    );
    assert!(
        preview
            .env_vars
            .contains(&("OLLAMA_KEEP_ALIVE".to_owned(), "180s".to_owned()))
    );
    assert!(preview.omitted_flags.iter().any(|w| w.param == "mlock"));
    assert!(preview.command_line.contains("serve"));

    // Non-loopback host must be rejected (Decision D3).
    let bad_cfg = EngineConfig {
        host: "0.0.0.0".to_owned(),
        port: 11434,
        ..EngineConfig::default()
    };
    assert!(preview_ollama_command_for_state(&state, &bad_cfg, None, None).is_err());

    // Invalid Ollama model tag must be rejected.
    assert!(preview_ollama_command_for_state(&state, &cfg, Some("bad;rm -rf /"), None).is_err());

    state.telemetry.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn h6_03_tray_should_restart_last_engine_checks_matching_kind_and_binary() {
    let mut snap = EngineRuntimeSnapshot {
        engine_kind: EngineKind::LlamaCpp,
        status: EngineStatus::Stopped,
        binary_path: None,
        active_model: None,
        endpoint: None,
        pid: None,
        command_args: Vec::new(),
        env_vars: Vec::new(),
        command_line: None,
        omitted_flags: Vec::new(),
        restart_attempts: 0,
        max_restart_attempts: 0,
        auto_restart_enabled: false,
        idle_timeout_secs: None,
        idle_remaining_secs: None,
        last_note: None,
        last_note_code: None,
        log_file_path: PathBuf::new(),
        safety_warnings: Vec::new(),
        metrics_enabled: false,
        api_key_protected: false,
        router_bridge_active: false,
    };
    assert!(!tray_should_restart_last_engine(
        &snap,
        EngineKind::LlamaCpp
    ));

    snap.binary_path = Some(PathBuf::from("llama-server"));
    assert!(tray_should_restart_last_engine(&snap, EngineKind::LlamaCpp));
    assert!(!tray_should_restart_last_engine(&snap, EngineKind::Ollama));

    snap.engine_kind = EngineKind::Ollama;
    assert!(tray_should_restart_last_engine(&snap, EngineKind::Ollama));
    assert!(!tray_should_restart_last_engine(
        &snap,
        EngineKind::LlamaCpp
    ));
}

#[test]
fn h5_06_caches_ollama_version_probe_by_path_size_and_mtime() {
    let dir =
        std::env::temp_dir().join(format!("speedia_h5_06_ollama_cache_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let paths = SpeediaPaths::from_base_dir(&dir);
    let state = AppEngineState::with_platform(
        paths,
        Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
    );
    let bin = dir.join(ollama_exe_name());
    std::fs::write(&bin, b"v1").expect("write v1 stub");

    let mut calls = 0_usize;
    let first = state.probe_ollama_version_cached_with_fn(&bin, |_| {
        calls += 1;
        Some("0.33.2".to_owned())
    });
    let second = state.probe_ollama_version_cached_with_fn(&bin, |_| {
        calls += 1;
        Some("0.99.0".to_owned())
    });
    assert_eq!(first.as_deref(), Some("0.33.2"));
    assert_eq!(second.as_deref(), Some("0.33.2"));
    assert_eq!(calls, 1, "second probe must hit cache");

    // Changing binary size invalidates the cached version.
    std::fs::write(&bin, b"v2-longer").expect("write v2 stub");
    let third = state.probe_ollama_version_cached_with_fn(&bin, |_| {
        calls += 1;
        Some("0.34.0".to_owned())
    });
    assert_eq!(third.as_deref(), Some("0.34.0"));
    assert_eq!(calls, 2, "changed binary size must invalidate cache");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn spd_08_configure_web_panel_rejects_engine_port_collision_and_rolls_back_on_save_failure() {
    let dir = std::env::temp_dir().join(format!(
        "speedia_spd08_panel_rollback_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let paths = SpeediaPaths::from_base_dir(&dir);
    paths.ensure_dirs().expect("ensure dirs");
    let state = AppEngineState::with_platform(
        paths.clone(),
        Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
    );

    let settings = state.load_settings_checked();
    let err_llama = configure_web_panel_for_state(&state, true, Some(settings.port))
        .expect_err("collision with llama-server port must fail");
    assert!(err_llama.contains("conflicts"));
    assert!(!state.web_panel.snapshot().running);

    let err_ollama = configure_web_panel_for_state(&state, true, Some(settings.ollama_port))
        .expect_err("collision with ollama port must fail");
    assert!(err_ollama.contains("conflicts"));
    assert!(!state.web_panel.snapshot().running);

    // Replacing engine.json with a directory forces save_settings_checked to fail on rename ->
    // web panel must roll back to stopped.
    let settings_path = paths.engine_settings_path();
    let _ = std::fs::remove_file(&settings_path);
    std::fs::create_dir_all(&settings_path).expect("create blocking dir at engine.json");
    let err_save =
        configure_web_panel_for_state(&state, true, None).expect_err("save failure must propagate");
    assert!(!err_save.is_empty());
    assert!(
        !state.web_panel.snapshot().running,
        "web panel must roll back to stopped when save_settings_checked fails"
    );
    let _ = std::fs::remove_dir_all(&settings_path);

    state.telemetry.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn startup_cleans_orphaned_engine_session_and_preserves_locked_active_session() {
    use speedia_engine::{
        ENGINE_SESSION_SCHEMA_V1, EngineSessionBridgeFile, write_engine_session_file,
    };

    let root = std::env::temp_dir().join(format!(
        "speedia_router_bridge_startup_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root);
    paths.ensure_dirs().expect("ensure dirs");

    let session = EngineSessionBridgeFile {
        schema: ENGINE_SESSION_SCHEMA_V1.to_owned(),
        engine_kind: EngineKind::LlamaCpp,
        host: "127.0.0.1".to_owned(),
        port: 8080,
        pid: 4242,
        api_key: Some("ab".repeat(32)),
        started_at_unix_ms: 1_798_687_691_000,
    };
    write_engine_session_file(&paths, &session).expect("seed session file");
    assert!(paths.engine_session_path().is_file());

    // 1. When another instance holds the engine lock, startup must preserve engine_session.json.
    let active_lock =
        speedia_platform::InstanceLock::try_acquire(&paths.config_dir).expect("hold engine lock");
    let state_locked = prepare_startup_state_with_hooks(
        || Ok(paths.clone()),
        SpeediaPaths::ensure_dirs_with_warnings,
        Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
        |title, msg| panic!("unexpected fatal error: {title}: {msg}"),
    )
    .expect("startup succeeds with active lock");
    assert!(
        paths.engine_session_path().is_file(),
        "must not delete active engine_session.json held by another instance"
    );
    state_locked.telemetry.shutdown();
    drop(active_lock);

    // 2. When no engine lock is held, startup must delete orphaned engine_session.json.
    let state_clean = prepare_startup_state_with_hooks(
        || Ok(paths.clone()),
        SpeediaPaths::ensure_dirs_with_warnings,
        Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
        |title, msg| panic!("unexpected fatal error: {title}: {msg}"),
    )
    .expect("startup succeeds cleanly");
    assert!(
        !paths.engine_session_path().exists(),
        "orphaned engine_session.json must be removed on startup"
    );
    state_clean.telemetry.shutdown();

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn local_router_bridge_ipc_persists_setting_and_forwards_lifecycle_options() {
    let root =
        std::env::temp_dir().join(format!("speedia_router_bridge_ipc_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root);
    paths.ensure_dirs().expect("ensure dirs");
    let state = AppEngineState::with_platform(
        paths.clone(),
        Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
    );

    let initial = get_local_router_bridge_status_for_state(&state);
    assert!(!initial.enabled);
    assert!(!initial.session_file_active);
    assert!(!initial.desktop_portable);

    let enabled = set_local_router_bridge_for_state(&state, true).expect("enable bridge");
    assert!(enabled.enabled);
    assert!(!enabled.session_file_active);
    let saved_on = speedia_engine::load_settings(&paths).expect("load engine.json");
    assert!(saved_on.allow_local_router_bridge);
    assert!(
        lifecycle_options_from_settings(&saved_on, &state.system_guard).allow_local_router_bridge
    );

    let disabled = set_local_router_bridge_for_state(&state, false).expect("disable bridge");
    assert!(!disabled.enabled);
    assert!(!disabled.session_file_active);
    let saved_off = speedia_engine::load_settings(&paths).expect("load engine.json");
    assert!(!saved_off.allow_local_router_bridge);
    assert!(
        !lifecycle_options_from_settings(&saved_off, &state.system_guard).allow_local_router_bridge
    );

    state.telemetry.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn bench_report_export_save_import_and_seed_option_propagation() {
    use speedia_core::bench_report::{MAX_BENCH_REPORT_BYTES, ShareableBenchConfig};
    use speedia_core::hardware::PowerState;
    use speedia_core::tuner::TUNER_REPORT_SCHEMA_V2;

    let root = std::env::temp_dir().join(format!("speedia_tauri_bench_rep_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root.join("app_data"));
    paths.ensure_dirs().expect("ensure dirs");
    let export_dir = root.join("user_exports");
    std::fs::create_dir_all(&export_dir).expect("create export dir");

    let platform = Arc::new(speedia_platform::MockPlatform::windows_with_high_performance());
    let state = AppEngineState::with_platform(paths.clone(), platform);

    let model_path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures/small_3b_q4_k_m.gguf");
    let model = read_model_info(&model_path).expect("read model");
    let hw = collect_hardware_for_platform(state.platform.as_ref(), &paths, None);
    let identity = state.resolve_bench_cache_identity(None, None);
    let key = BenchCacheKey::build_full(
        &model,
        identity.engine_version.as_deref(),
        &identity.engine_backends,
        &hw,
        false,
        Some(OptimizationGoal::Fast),
        None,
    );

    let mut chosen = EngineConfig::new(model_path.to_string_lossy());
    chosen.threads = Some(4);
    chosen.gpu_layers = Some(0);
    chosen.ctx_size = Some(4096);
    chosen.batch_size = Some(512);
    chosen.ubatch_size = Some(256);
    chosen.override_tensors = vec![".ffn_.*_exps.=CPU".to_owned()];

    let make_report = |completed: bool, budget_exhausted: bool, throttling: bool| TunerReport {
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
        quantization: model.metadata.quantization.display_name(),
        engine_version: identity.engine_version.clone(),
        power_state: Some(PowerState::Battery),
        extended_thermal_test: true,
        throttling_detected: throttling,
        elapsed_ms: 1500,
        defaults_config: Some(EngineConfig::new(model_path.to_string_lossy())),
        defaults_pp_tps: Some(80.0),
        defaults_tg_tps: Some(10.0),
        baseline_config: chosen.clone(),
        baseline_pp_tps: 82.0,
        baseline_tg_tps: 11.5,
        chosen_config: chosen.clone(),
        chosen_pp_tps: 84.0,
        chosen_tg_tps: 12.0,
        tg_improvement_percent: 20.0,
        pp_improvement_percent: 5.0,
        tg_delta_vs_defaults_percent: Some(20.0),
        pp_delta_vs_defaults_percent: Some(5.0),
        tg_delta_vs_heuristic_percent: 4.35,
        pp_delta_vs_heuristic_percent: 2.44,
        defaults_were_already_best: false,
        heuristic_was_already_best: false,
        profiles: Vec::new(),
        trials: Vec::new(),
        alternatives: Vec::new(),
        warnings: vec!["C:\\Users\\secret\\private.gguf".to_owned()],
    };

    // Partial report is rejected on export.
    let mut store = BenchCacheStore::new();
    store.upsert(key.clone(), make_report(false, true, false));
    state
        .save_bench_cache_checked(&store)
        .expect("save partial");
    let partial_err =
        export_bench_report_v1_for_state(&state, &model_path, Some(OptimizationGoal::Fast))
            .expect_err("partial must be rejected");
    assert!(partial_err.to_lowercase().contains("incomplete"));

    // Complete report exports cleanly with zero leaked paths and battery/throttling warnings.
    store.upsert(key.clone(), make_report(true, false, true));
    state
        .save_bench_cache_checked(&store)
        .expect("save complete");
    let exported =
        export_bench_report_v1_for_state(&state, &model_path, Some(OptimizationGoal::Fast))
            .expect("export complete");
    assert!(exported.json.len() <= MAX_BENCH_REPORT_BYTES);
    assert!(!exported.json.contains("small_3b_q4_k_m.gguf"));
    assert!(!exported.json.contains("secret"));
    assert!(!exported.json.contains("overrideTensors"));
    assert!(exported.suggested_filename.ends_with(".json"));
    assert!(
        exported
            .warnings
            .iter()
            .any(|w| w.to_lowercase().contains("throttling")),
        "expected throttling warning, got {:?}",
        exported.warnings
    );
    assert!(
        exported
            .warnings
            .iter()
            .any(|w| w.to_lowercase().contains("battery")),
        "expected battery warning, got {:?}",
        exported.warnings
    );

    // Save rejects internal SpeedIA directories and writes externally.
    assert!(
        save_bench_report_v1_to_path_for_state(
            &state,
            &model_path,
            Some(OptimizationGoal::Fast),
            &paths.config_dir.join("bad.json"),
        )
        .is_err()
    );
    let saved_file = export_dir.join(&exported.suggested_filename);
    save_bench_report_v1_to_path_for_state(
        &state,
        &model_path,
        Some(OptimizationGoal::Fast),
        &saved_file,
    )
    .expect("save external report");
    assert!(saved_file.is_file());

    // Import validates, reports hash matches, and rejects >8 KiB & non-.json.
    let preview =
        import_bench_report_v1_from_path_for_state(&state, &saved_file, Some(&model_path))
            .expect("import saved report");
    assert!(preview.model_hash_matches);
    assert!(preview.hardware_hash_matches);
    assert_eq!(preview.report.winning_config.threads, Some(4));

    let bad_txt = export_dir.join("bad.txt");
    std::fs::write(&bad_txt, &exported.json).expect("write txt");
    assert!(import_bench_report_v1_from_path_for_state(&state, &bad_txt, None).is_err());

    let huge = export_dir.join("huge.json");
    std::fs::write(
        &huge,
        format!("{}{}", exported.json, " ".repeat(MAX_BENCH_REPORT_BYTES)),
    )
    .expect("write huge");
    assert!(import_bench_report_v1_from_path_for_state(&state, &huge, None).is_err());

    // resolve_tuner_options_for_start propagates seed when !resume and ignores new seed when resume.
    let settings = state.load_settings_checked();
    let seed = ShareableBenchConfig {
        threads: Some(3),
        gpu_layers: Some(0),
        ..ShareableBenchConfig::default()
    };
    let fresh_opts = resolve_tuner_options_for_start(
        &state,
        &model_path,
        OptimizationGoal::Fast,
        &TunerStartOptions {
            resume: Some(false),
            seed_config: Some(seed.clone()),
            seed_label: Some("Peer\u{202E}PC".to_owned()),
            ..TunerStartOptions::default()
        },
        &settings,
        DEFAULT_TIME_BUDGET_SECS,
    );
    assert_eq!(fresh_opts.seed_config, Some(seed.clone()));
    assert_eq!(fresh_opts.seed_label.as_deref(), Some("PeerPC"));

    let resume_opts = resolve_tuner_options_for_start(
        &state,
        &model_path,
        OptimizationGoal::Fast,
        &TunerStartOptions {
            resume: Some(true),
            seed_config: Some(seed),
            seed_label: Some("ShouldIgnore".to_owned()),
            ..TunerStartOptions::default()
        },
        &settings,
        DEFAULT_TIME_BUDGET_SECS,
    );
    assert_eq!(resume_opts.seed_config, None);
    assert_eq!(resume_opts.seed_label, None);

    state.telemetry.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}
