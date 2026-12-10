//! Integration tests for Stage 5 `LlamaBenchDriver` and `run_autotune_with_engine`
//! using `tests/fixtures/fake_llama_bench.rs` and GGUF metadata fixtures.
//!
//! Note: Tests that mutate process-wide environment variables serialize on `ENV_MUTEX`.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use speedia_core::OptimizationGoal;
use speedia_core::gguf::read_model_info;
use speedia_core::hardware::{
    CpuInfo, Detected, GpuInfo, GpuKind, GpuSource, HardwareFingerprint, OsInfo, PowerState,
    RamInfo,
};
use speedia_core::tuner::{TrialOutcome, TunerOptions, TunerOutcome, TunerStep};
use speedia_engine::{SpeediaPaths, probe_llama_bench, run_autotune_with_engine};

static FAKE_BENCH_BIN: OnceLock<PathBuf> = OnceLock::new();
static ENV_MUTEX: Mutex<()> = Mutex::new(());

fn fake_bench_binary() -> &'static PathBuf {
    FAKE_BENCH_BIN.get_or_init(|| {
        let out_dir =
            std::env::temp_dir().join(format!("speedia_fake_bench_{}", std::process::id()));
        std::fs::create_dir_all(&out_dir).expect("create fake bench dir");
        let exe_name = if cfg!(target_os = "windows") {
            "llama-bench.exe"
        } else {
            "llama-bench"
        };
        let exe_path = out_dir.join(exe_name);
        let src_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("tests")
            .join("fixtures")
            .join("fake_llama_bench.rs");
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
        let status = Command::new(rustc)
            .arg(&src_path)
            .arg("-o")
            .arg(&exe_path)
            .status()
            .expect("compile fake_llama_bench.rs");
        assert!(status.success(), "rustc failed on fake_llama_bench.rs");
        exe_path
    })
}

fn fixture_model_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("tests")
        .join("fixtures")
        .join("small_3b_q4_k_m.gguf")
}

fn sample_hw(power: PowerState) -> HardwareFingerprint {
    HardwareFingerprint {
        schema: speedia_core::hardware::HARDWARE_SCHEMA_V1.to_owned(),
        cpu: CpuInfo {
            model: Detected::known("AMD Ryzen 5 7530U".to_owned()),
            arch: "x86_64".to_owned(),
            physical_cores: Detected::known(6),
            logical_cores: Detected::known(12),
            instruction_sets: vec!["avx2".to_owned()],
        },
        ram: RamInfo {
            total_bytes: Detected::known(32 * 1024 * 1024 * 1024),
            available_bytes: Detected::known(20 * 1024 * 1024 * 1024),
            speed_mts: Detected::known(3200),
            channels: Detected::known(2),
            memory_type: Detected::known("DDR4".to_owned()),
            module_count: Detected::known(2),
        },
        gpus: vec![GpuInfo {
            name: "Mock Vulkan GPU".to_owned(),
            vendor: Some("AMD".to_owned()),
            kind: GpuKind::Dedicated,
            vram_total_bytes: Detected::known(8 * 1024 * 1024 * 1024),
            vram_free_bytes: Detected::known(8 * 1024 * 1024 * 1024),
            shared_memory_bytes: Detected::known(8 * 1024 * 1024 * 1024),
            backend: Detected::known("vulkan".to_owned()),
            engine_device_id: Some("Vulkan0".to_owned()),
            source: GpuSource::Merged,
        }],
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

fn temp_paths(tag: &str) -> (PathBuf, SpeediaPaths) {
    let root = std::env::temp_dir().join(format!("speedia_bench_it_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root);
    paths.ensure_dirs().expect("ensure dirs");
    (root, paths)
}

fn lock_env() -> std::sync::MutexGuard<'static, ()> {
    ENV_MUTEX
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct EnvReset(&'static [&'static str]);

impl Drop for EnvReset {
    fn drop(&mut self) {
        for key in self.0 {
            // SAFETY: Tests holding `ENV_MUTEX` serialize all env mutations in this test binary.
            unsafe { std::env::remove_var(key) };
        }
    }
}

#[test]
fn probes_fake_bench_improves_over_heuristic_and_uses_cache() {
    let _lock = lock_env();
    let _reset = EnvReset(&[
        "SPEEDIA_FAKE_BENCH_OOM_NGL",
        "SPEEDIA_FAKE_BENCH_DELAY_MS",
        "SPEEDIA_FAKE_BENCH_HEURISTIC_BEST",
        "SPEEDIA_FAKE_BENCH_THROTTLE",
    ]);

    let bench_bin = fake_bench_binary();
    let probe = probe_llama_bench(bench_bin).expect("probe fake bench");
    assert_eq!(
        probe.capabilities.version.as_deref(),
        Some("13091 (fakebench)")
    );
    assert!(probe.capabilities.has_no_warmup);
    assert!(probe.capabilities.has_offline);
    assert!(probe.capabilities.backends.iter().any(|b| b == "vulkan"));

    let (root, paths) = temp_paths("cache");
    let model = read_model_info(&fixture_model_path()).expect("read model");
    let hw = sample_hw(PowerState::Ac);
    let cancel = Arc::new(AtomicBool::new(false));

    let outcome = run_autotune_with_engine(
        &paths,
        Some(bench_bin),
        &hw,
        &model,
        None,
        TunerOptions {
            goal: OptimizationGoal::Fast,
            ..TunerOptions::default()
        },
        Arc::clone(&cancel),
        |_| {},
    )
    .expect("run autotune");

    let TunerOutcome::Completed(report) = outcome else {
        panic!("expected completion");
    };
    assert!(!report.from_cache);
    assert!(!report.heuristic_was_already_best);
    assert!(report.chosen_tg_tps > report.baseline_tg_tps);
    assert_eq!(report.profiles.len(), 3);
    assert!(!report.alternatives.is_empty());
    assert!(paths.bench_cache_path().is_file());
    assert!(!paths.tuner_checkpoint_path().exists());

    // Second invocation with the same goal must hit bench_cache.json cleanly.
    let cached = run_autotune_with_engine(
        &paths,
        Some(bench_bin),
        &hw,
        &model,
        None,
        TunerOptions {
            goal: OptimizationGoal::Fast,
            ..TunerOptions::default()
        },
        Arc::clone(&cancel),
        |_| {},
    )
    .expect("cached autotune");
    let TunerOutcome::Completed(cached_report) = cached else {
        panic!("expected cached completion");
    };
    assert!(cached_report.from_cache);
    assert_eq!(cached_report.selected_goal, OptimizationGoal::Fast);

    // Different optimization goal (LongContext optimizes pp, not tg) must not collide in cache (H3-07).
    let long_ctx = run_autotune_with_engine(
        &paths,
        Some(bench_bin),
        &hw,
        &model,
        None,
        TunerOptions {
            goal: OptimizationGoal::LongContext,
            ..TunerOptions::default()
        },
        cancel,
        |_| {},
    )
    .expect("long_context autotune");
    let TunerOutcome::Completed(long_ctx_report) = long_ctx else {
        panic!("expected long_context completion");
    };
    assert!(!long_ctx_report.from_cache);
    assert_eq!(long_ctx_report.selected_goal, OptimizationGoal::LongContext);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn exit_zero_with_oom_phrase_in_stderr_does_not_trigger_false_oom() {
    let _lock = lock_env();
    let _reset = EnvReset(&["SPEEDIA_FAKE_BENCH_STDERR_LINE"]);

    let bench_bin = fake_bench_binary();
    let model = read_model_info(&fixture_model_path()).expect("read model");
    let hw = sample_hw(PowerState::Ac);
    let (root, paths) = temp_paths("exit_zero_stderr");

    // Even if stderr mentions "out of memory" / "memory allocation" on a successful exit-0 run
    // with valid JSON output, execute_once must NOT misclassify it as OutOfMemory.
    // SAFETY: Serialized via ENV_MUTEX.
    unsafe {
        std::env::set_var(
            "SPEEDIA_FAKE_BENCH_STDERR_LINE",
            "info: ggml_vulkan memory allocation stats (not out of memory)",
        );
    }

    let outcome = run_autotune_with_engine(
        &paths,
        Some(bench_bin),
        &hw,
        &model,
        None,
        TunerOptions::default(),
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .expect("exit-0 bench with benign stderr must succeed");
    assert!(matches!(outcome, TunerOutcome::Completed(_)));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn handles_oom_backoff_heuristic_best_throttling_and_cancel_resume() {
    let _lock = lock_env();
    let _reset = EnvReset(&[
        "SPEEDIA_FAKE_BENCH_OOM_NGL",
        "SPEEDIA_FAKE_BENCH_DELAY_MS",
        "SPEEDIA_FAKE_BENCH_HEURISTIC_BEST",
        "SPEEDIA_FAKE_BENCH_THROTTLE",
    ]);

    let bench_bin = fake_bench_binary();
    let model = read_model_info(&fixture_model_path()).expect("read model");
    let hw = sample_hw(PowerState::Battery);

    // 1. OOM backoff + throttling
    let (root1, paths1) = temp_paths("oom_throttle");
    // SAFETY: Serialized via ENV_MUTEX.
    unsafe {
        std::env::set_var("SPEEDIA_FAKE_BENCH_OOM_NGL", "14");
        std::env::set_var("SPEEDIA_FAKE_BENCH_THROTTLE", "1");
    }
    let cancel1 = Arc::new(AtomicBool::new(false));
    let outcome1 = run_autotune_with_engine(
        &paths1,
        Some(bench_bin),
        &hw,
        &model,
        None,
        TunerOptions::default(),
        cancel1,
        |_| {},
    )
    .expect("oom backoff run");
    let TunerOutcome::Completed(rep1) = outcome1 else {
        panic!("expected completion after OOM backoff");
    };
    assert!(rep1.throttling_detected);
    assert!(
        rep1.trials
            .iter()
            .any(|t| t.outcome == TrialOutcome::OutOfMemory)
    );
    assert!(rep1.chosen_config.gpu_layers.unwrap_or(0) < 14);
    let _ = std::fs::remove_dir_all(&root1);

    // 2. Heuristic already best
    let (root2, paths2) = temp_paths("heur_best");
    let hw_ac = sample_hw(PowerState::Ac);
    // SAFETY: Serialized via ENV_MUTEX.
    unsafe {
        std::env::remove_var("SPEEDIA_FAKE_BENCH_OOM_NGL");
        std::env::remove_var("SPEEDIA_FAKE_BENCH_THROTTLE");
        std::env::set_var("SPEEDIA_FAKE_BENCH_HEURISTIC_BEST", "1");
    }
    let cancel2 = Arc::new(AtomicBool::new(false));
    let outcome2 = run_autotune_with_engine(
        &paths2,
        Some(bench_bin),
        &hw_ac,
        &model,
        None,
        TunerOptions::default(),
        cancel2,
        |_| {},
    )
    .expect("heuristic best run");
    let TunerOutcome::Completed(rep2) = outcome2 else {
        panic!("expected completion");
    };
    assert!(rep2.heuristic_was_already_best);
    let _ = std::fs::remove_dir_all(&root2);

    // 3. Mid-run cancel + checkpoint + resume (deterministic trigger after >= 2 completed trials)
    let (root3, paths3) = temp_paths("cancel_resume");
    // SAFETY: Serialized via ENV_MUTEX.
    unsafe {
        std::env::remove_var("SPEEDIA_FAKE_BENCH_HEURISTIC_BEST");
        std::env::set_var("SPEEDIA_FAKE_BENCH_DELAY_MS", "40");
    }
    let cancel3 = Arc::new(AtomicBool::new(false));
    let cancel_trigger = Arc::clone(&cancel3);
    let cancelled = run_autotune_with_engine(
        &paths3,
        Some(bench_bin),
        &hw,
        &model,
        None,
        TunerOptions::default(),
        cancel3,
        move |ev| {
            if ev.completed_trials >= 2 {
                cancel_trigger.store(true, Ordering::SeqCst);
            }
        },
    )
    .expect("cancelled run");
    let TunerOutcome::Cancelled { checkpoint } = cancelled else {
        panic!("expected Cancelled outcome");
    };
    assert!(paths3.tuner_checkpoint_path().is_file());
    assert!(!checkpoint.completed_trials.is_empty());

    // Resume without delay
    // SAFETY: Serialized via ENV_MUTEX.
    unsafe {
        std::env::remove_var("SPEEDIA_FAKE_BENCH_DELAY_MS");
    }
    let cancel4 = Arc::new(AtomicBool::new(false));
    let mut saw_resumed_flag = false;
    let resumed = run_autotune_with_engine(
        &paths3,
        Some(bench_bin),
        &hw,
        &model,
        None,
        TunerOptions {
            resume: true,
            ..TunerOptions::default()
        },
        cancel4,
        |ev| {
            if ev.resumed_from_checkpoint {
                saw_resumed_flag = true;
            }
        },
    )
    .expect("resumed run");
    let TunerOutcome::Completed(rep3) = resumed else {
        panic!("expected completion after resume");
    };
    assert!(saw_resumed_flag);
    assert!(rep3.trials.iter().any(|t| t.step == TunerStep::Threads));
    assert!(!paths3.tuner_checkpoint_path().exists());

    let _ = std::fs::remove_dir_all(&root3);
}
