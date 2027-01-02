use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};

use std::fs;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use crate::OptimizationGoal;
use crate::engine_config::{EngineConfig, FlashAttnMode};
use crate::gguf::ModelInfo;
use crate::hardware::{HardwareFingerprint, PowerState};
use crate::heuristics::suggest_config;
use crate::planner::{KvCacheType, PlanRequest, plan_memory};

use super::profiles::config_bench_signature;
use super::*;
use crate::gguf::{GgufMetadata, QuantizationType};
use crate::hardware::{CpuInfo, Detected, GpuInfo, GpuKind, GpuSource, OsInfo, RamInfo};

const REAL_BENCH_HELP_B13091: &str = "\
usage: llama-bench.exe [options]
  -h, --help
  --version
  -r, --repetitions <n>
  -o, --output <csv|json|jsonl|md|sql>
  --no-warmup
  --offline
  -m, --model <filename>
  -p, --n-prompt <n>
  -n, --n-gen <n>
  -d, --n-depth <n>
  -b, --batch-size <n>
  -ub, --ubatch-size <n>
  -ctk, --cache-type-k <t>
  -ctv, --cache-type-v <t>
  -t, --threads <n>
  -ngl, --n-gpu-layers <n>
  -ncmoe, --n-cpu-moe <n>
  -fa, --flash-attn <on|off|auto>
  -lm, --load-mode <auto|none|mmap|mlock|mmap+mlock|dio>
  -ot --override-tensor <expr>
";

fn sample_hw(power: PowerState, dedicated_vram_gib: Option<u64>) -> HardwareFingerprint {
    let mut gpus = Vec::new();
    if let Some(vram) = dedicated_vram_gib {
        gpus.push(GpuInfo {
            name: "NVIDIA GeForce RTX 4070".to_owned(),
            vendor: Some("NVIDIA".to_owned()),
            kind: GpuKind::Dedicated,
            vram_total_bytes: Detected::known(vram * 1024 * 1024 * 1024),
            vram_free_bytes: Detected::known(vram * 1024 * 1024 * 1024),
            shared_memory_bytes: Detected::known(8 * 1024 * 1024 * 1024),
            backend: Detected::known("cuda".to_owned()),
            engine_device_id: Some("CUDA0".to_owned()),
            source: GpuSource::Merged,
        });
    }
    HardwareFingerprint {
        schema: crate::hardware::HARDWARE_SCHEMA_V1.to_owned(),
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
        gpus,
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

fn sample_model() -> ModelInfo {
    ModelInfo {
        schema: crate::gguf::MODEL_SCHEMA_V1.to_owned(),
        path: "C:\\models\\llama-3.2-3b-q4_k_m.gguf".to_owned(),
        file_size_bytes: 2 * 1024 * 1024 * 1024,
        fast_hash: "deadbeef1234".to_owned(),
        metadata: GgufMetadata {
            version: 3,
            tensor_count: 255,
            metadata_kv_count: 20,
            architecture: "llama".to_owned(),
            name: Some("Llama-3.2-3B".to_owned()),
            size_label: Some("3B".to_owned()),
            general_type: Some("model".to_owned()),
            file_type: Some(15),
            quantization: QuantizationType::Q4KM,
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
    }
}

struct MockBenchRunner {
    caps: BenchCapabilities,
    cancelled: AtomicBool,
    calls: RefCell<Vec<BenchRunParams>>,
    oom_above_ngl: Option<u32>,
    cancel_after_calls: Option<usize>,
    heuristic_best: bool,
    throttling: bool,
}

impl MockBenchRunner {
    fn new(caps: BenchCapabilities) -> Self {
        Self {
            caps,
            cancelled: AtomicBool::new(false),
            calls: RefCell::new(Vec::new()),
            oom_above_ngl: None,
            cancel_after_calls: None,
            heuristic_best: false,
            throttling: false,
        }
    }
}

impl BenchRunner for MockBenchRunner {
    fn capabilities(&self) -> &BenchCapabilities {
        &self.caps
    }

    fn run_bench(
        &self,
        params: &BenchRunParams,
        _remaining_budget: Duration,
    ) -> Result<BenchMeasurement, BenchFailureKind> {
        let call_num = {
            let mut guard = self.calls.borrow_mut();
            guard.push(params.clone());
            guard.len()
        };

        if let Some(limit) = self.cancel_after_calls
            && call_num > limit
        {
            self.cancelled.store(true, Ordering::SeqCst);
            return Err(BenchFailureKind::Cancelled);
        }

        if let Some(oom_ngl) = self.oom_above_ngl
            && params.gpu_layers.unwrap_or(0) >= oom_ngl
        {
            return Err(BenchFailureKind::OutOfMemory {
                detail: "vk::OutOfDeviceMemoryError".to_owned(),
            });
        }

        let threads = params.threads.unwrap_or(6);
        let ngl = params.gpu_layers.unwrap_or(0);
        let batch = params.batch_size.unwrap_or(512);
        let ubatch = params.ubatch_size.unwrap_or(256);
        let fa_on = params.flash_attn == Some(FlashAttnMode::On);
        let q8_kv = params.cache_type_k == Some(KvCacheType::Q8_0);

        let (tg, pp) = if self.heuristic_best {
            let t_score = if threads == 6 { 30.0 } else { 28.0 };
            let ngl_score = if ngl >= 28 { 10.0 } else { 2.0 };
            let pp_score = if batch == 2048 && ubatch == 512 {
                180.0
            } else {
                160.0
            };
            (
                t_score + ngl_score + if fa_on { 2.0 } else { 0.0 },
                pp_score,
            )
        } else {
            // Make -t 5 (step from 3..12) or -t 4 faster than baseline -t 6, -b 512 faster than 2048, -fa off faster, etc.
            let t_bonus = match threads {
                3 => 36.0,
                5 => 38.0,
                7 => 34.0,
                _ => 30.0,
            };
            let ngl_bonus = if ngl >= 28 {
                16.0
            } else if ngl >= 14 {
                12.0
            } else {
                0.0
            };
            let kv_bonus = if q8_kv { 3.5 } else { 0.0 };
            let fa_bonus = if fa_on { 0.0 } else { 3.0 };
            let pp_base = match (batch, ubatch) {
                (512, 256) => 240.0,
                (512, _) => 210.0,
                (1024, _) => 195.0,
                _ => 170.0,
            };
            (
                t_bonus + ngl_bonus + kv_bonus + fa_bonus,
                pp_base + (ngl as f64) * 2.0,
            )
        };

        let tg_samples = if self.throttling {
            vec![tg * 1.15, tg, tg * 0.85]
        } else {
            vec![tg * 0.99, tg, tg * 1.01]
        };

        Ok(BenchMeasurement {
            pp_tokens_per_sec: pp,
            tg_tokens_per_sec: tg,
            pp_samples: vec![pp * 0.99, pp, pp * 1.01],
            tg_samples,
            repetitions: params.repetitions,
            n_prompt: params.n_prompt,
            n_gen: params.n_gen,
            warmup_discarded: true,
            elapsed_ms: 25,
            throttling_detected: self.throttling,
            build_number: Some(13091),
            build_commit: Some("7c02357ab".to_owned()),
            backends: Some("Vulkan".to_owned()),
        })
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

#[test]
fn computes_exact_median_and_parses_llama_bench_json() {
    assert_eq!(compute_median(&[10.0, 30.0, 20.0]), Some(20.0));
    assert_eq!(compute_median(&[10.0, 20.0, 30.0, 40.0]), Some(25.0));
    assert_eq!(compute_median(&[]), None);

    let raw_json = r#"
[
  {
"build_commit": "7c02357ab",
"build_number": 13091,
"backends": "Vulkan",
"n_prompt": 512,
"n_gen": 0,
"avg_ts": 152.5,
"samples_ts": [150.0, 160.0, 151.0]
  },
  {
"build_commit": "7c02357ab",
"build_number": 13091,
"backends": "Vulkan",
"n_prompt": 0,
"n_gen": 128,
"avg_ts": 25.0,
"samples_ts": [28.0, 25.0, 23.0]
  }
]
"#;
    let parsed = parse_llama_bench_json(raw_json).expect("parse json");
    assert_eq!(parsed.pp_tokens_per_sec, 151.0);
    assert_eq!(parsed.tg_tokens_per_sec, 25.0);
    assert_eq!(parsed.repetitions, 3);
    assert!(parsed.throttling_detected);
    assert_eq!(parsed.build_number, Some(13091));
}

#[test]
fn detects_oom_and_builds_bench_args_from_b13091_help() {
    assert!(is_oom_output("ggml_vulkan: vk::OutOfDeviceMemoryError", ""));
    assert!(is_oom_output("", "CUDA error: out of memory"));
    assert!(!is_oom_output("model loaded successfully", ""));

    let caps = BenchCapabilities::from_help(
        REAL_BENCH_HELP_B13091,
        Some("13091".to_owned()),
        vec!["vulkan".to_owned()],
    );
    assert!(caps.has_no_warmup);
    assert!(caps.has_offline);
    assert!(caps.has_load_mode);
    assert!(!caps.flash_attn_numeric);

    let params = BenchRunParams {
        model_path: "model.gguf".to_owned(),
        threads: Some(6),
        gpu_layers: Some(28),
        batch_size: Some(512),
        ubatch_size: Some(256),
        flash_attn: Some(FlashAttnMode::On),
        cache_type_k: Some(KvCacheType::Q8_0),
        cache_type_v: Some(KvCacheType::Q8_0),
        no_mmap: true,
        mlock: true,
        no_op_offload: false,
        cpu_moe: false,
        n_cpu_moe: None,
        fallback_cpu_moe_layers: None,
        override_tensors: Vec::new(),
        n_prompt: 512,
        n_gen: 128,
        repetitions: 3,
        n_depth: 0,
    };
    let args = build_llama_bench_args(&params, Some(&caps), false);
    assert!(args.contains(&"--offline".to_owned()));
    assert!(!args.contains(&"--no-warmup".to_owned()));
    assert!(args.windows(2).any(|w| w == ["-lm", "mlock"]));
    assert!(args.windows(2).any(|w| w == ["-fa", "on"]));
    assert!(args.windows(2).any(|w| w == ["-ctk", "q8_0"]));
}

#[test]
fn thread_and_gpu_candidates_respect_section_6_5_rules() {
    let hw = sample_hw(PowerState::Ac, Some(8));
    let threads = thread_candidates(&hw);
    // 6 physical, 12 logical -> focused <= 3 candidates: half phys (3), heuristic (6), logical (12)
    assert!(threads.len() <= 3);
    assert_eq!(threads, vec![3, 6, 12]);

    let model = sample_model();
    let plan = plan_memory(&hw, &model, &PlanRequest::default());
    let gpus = gpu_layers_candidates(&hw, &model, &plan, &["cuda".to_owned()]);
    // n_layer = 28 -> full offload recommends -ngl 29 (blocks + output layer) first.
    assert_eq!(gpus, vec![29, 14, 0]);

    let cpu_only = gpu_layers_candidates(&hw, &model, &plan, &["cpu".to_owned()]);
    assert!(cpu_only.is_empty() || !hw.gpus.is_empty());
}

#[test]
fn autotuner_improves_config_caches_and_generates_three_profiles() {
    let dir = std::env::temp_dir().join(format!("speedia_tuner_core_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create dir");
    let cache_path = dir.join("bench_cache.json");
    let cp_path = dir.join("tuner_checkpoint.json");

    let hw = sample_hw(PowerState::Ac, Some(8));
    let model = sample_model();
    let caps = BenchCapabilities::from_help(
        REAL_BENCH_HELP_B13091,
        Some("b13091".to_owned()),
        vec!["cuda".to_owned()],
    );
    let runner = MockBenchRunner::new(caps);
    let mut progress_count = 0_u32;

    let input = TunerInput {
        hardware: &hw,
        model: &model,
        supported_server_flags: None,
        engine_version: Some("b13091"),
        binary_path: Path::new("llama-bench.exe"),
        options: TunerOptions::default(),
        cache_path: Some(cache_path.clone()),
        checkpoint_path: Some(cp_path.clone()),
    };

    let outcome = run_autotune(&input, &runner, |_| progress_count += 1).expect("run autotune");
    let report = match outcome {
        TunerOutcome::Completed(r) => r,
        TunerOutcome::Cancelled { .. } => panic!("expected completion"),
    };

    assert!(!report.from_cache);
    assert!(!report.heuristic_was_already_best);
    assert!(report.chosen_tg_tps > report.baseline_tg_tps);
    assert!(report.tg_improvement_percent >= 3.0);
    assert_eq!(report.profiles.len(), 3);
    assert!(!report.alternatives.is_empty());
    assert!(cache_path.is_file());
    assert!(!cp_path.exists());
    assert!(progress_count > 0);
    // KV f16 fits comfortably and allow_kv_quality_loss is false -> KvCache step skipped.
    assert!(!report.trials.iter().any(|t| t.step == TunerStep::KvCache));

    // Second run hits cache without invoking MockBenchRunner.
    let calls_before = runner.calls.borrow().len();
    let cached_outcome = run_autotune(&input, &runner, |_| {}).expect("cached run");
    let cached_report = match cached_outcome {
        TunerOutcome::Completed(r) => r,
        TunerOutcome::Cancelled { .. } => panic!("expected cached completion"),
    };
    assert!(cached_report.from_cache);
    assert_eq!(runner.calls.borrow().len(), calls_before);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn autotuner_handles_oom_backoff_cancel_resume_and_battery_throttling() {
    let dir = std::env::temp_dir().join(format!("speedia_tuner_resume_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create dir");
    let cache_path = dir.join("bench_cache.json");
    let cp_path = dir.join("tuner_checkpoint.json");

    let hw = sample_hw(PowerState::Battery, Some(8));
    let model = sample_model();
    let caps = BenchCapabilities::from_help(
        REAL_BENCH_HELP_B13091,
        Some("b13091".to_owned()),
        vec!["cuda".to_owned()],
    );

    let mut runner1 = MockBenchRunner::new(caps.clone());
    runner1.oom_above_ngl = Some(28);
    runner1.cancel_after_calls = Some(4);

    let input1 = TunerInput {
        hardware: &hw,
        model: &model,
        supported_server_flags: None,
        engine_version: Some("b13091"),
        binary_path: Path::new("llama-bench.exe"),
        options: TunerOptions {
            allow_kv_quality_loss: true,
            ..TunerOptions::default()
        },
        cache_path: Some(cache_path.clone()),
        checkpoint_path: Some(cp_path.clone()),
    };

    let cancelled = run_autotune(&input1, &runner1, |_| {}).expect("cancel mid-run");
    assert!(matches!(cancelled, TunerOutcome::Cancelled { .. }));
    assert!(cp_path.is_file());

    // Resume with no cancellation and throttling enabled.
    let mut runner2 = MockBenchRunner::new(caps);
    runner2.oom_above_ngl = Some(28);
    runner2.throttling = true;

    let input2 = TunerInput {
        options: TunerOptions {
            resume: true,
            allow_kv_quality_loss: true,
            ..TunerOptions::default()
        },
        ..input1
    };

    let resumed = run_autotune(&input2, &runner2, |_| {}).expect("resume autotune");
    let report = match resumed {
        TunerOutcome::Completed(r) => r,
        TunerOutcome::Cancelled { .. } => panic!("expected completion after resume"),
    };

    assert!(report.extended_thermal_test);
    assert!(report.throttling_detected);
    assert_eq!(report.power_state, Some(PowerState::Battery));
    assert!(report.trials.iter().any(|t| t.step == TunerStep::KvCache));
    assert!(
        report
            .trials
            .iter()
            .any(|t| t.outcome == TrialOutcome::OutOfMemory)
    );
    assert!(!cp_path.exists());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn autotuner_confirms_when_heuristic_is_already_best() {
    let hw = sample_hw(PowerState::Ac, Some(8));
    let model = sample_model();
    let caps = BenchCapabilities::from_help(
        REAL_BENCH_HELP_B13091,
        Some("b13091".to_owned()),
        vec!["cuda".to_owned()],
    );
    let mut runner = MockBenchRunner::new(caps);
    runner.heuristic_best = true;

    let input = TunerInput {
        hardware: &hw,
        model: &model,
        supported_server_flags: None,
        engine_version: Some("b13091"),
        binary_path: Path::new("llama-bench.exe"),
        options: TunerOptions::default(),
        cache_path: None,
        checkpoint_path: None,
    };
    let outcome = run_autotune(&input, &runner, |_| {}).expect("heuristic best");
    let TunerOutcome::Completed(report) = outcome else {
        panic!("expected completion");
    };
    assert!(report.heuristic_was_already_best);
    assert!(!report.defaults_were_already_best);
    assert_eq!(report.tg_delta_vs_heuristic_percent, 0.0);
    assert!(report.tg_delta_vs_defaults_percent.is_some_and(|d| d > 3.0));
    assert_eq!(
        report.tg_improvement_percent,
        report.tg_delta_vs_defaults_percent.unwrap()
    );
}

#[test]
fn bench_cache_and_checkpoint_validate_configs_speeds_and_size_bounds() {
    let hw = sample_hw(PowerState::Ac, Some(8));
    let model = sample_model();
    let key = BenchCacheKey::build(&model, Some("b13091"), &hw, false);

    // Invalid EngineConfig (host 0.0.0.0) inside BenchCacheStore must fail validate().
    let mut bad_cfg = EngineConfig::new("m.gguf");
    bad_cfg.host = "0.0.0.0".to_owned();
    let bad_report = TunerReport {
        schema: TUNER_REPORT_SCHEMA_V2.to_owned(),
        cache_key: key.clone(),
        cache_key_digest: key.digest(),
        from_cache: false,
        completed: true,
        budget_exhausted: false,
        steps_done: None,
        steps_total: None,
        saved_to_cache: false,
        selected_goal: OptimizationGoal::Fast,
        model_name: "Demo".to_owned(),
        quantization: "Q4_K_M".to_owned(),
        engine_version: Some("b13091".to_owned()),
        power_state: Some(PowerState::Ac),
        extended_thermal_test: false,
        throttling_detected: false,
        elapsed_ms: 100,
        defaults_config: None,
        defaults_pp_tps: None,
        defaults_tg_tps: None,
        baseline_config: bad_cfg.clone(),
        baseline_pp_tps: 100.0,
        baseline_tg_tps: 30.0,
        chosen_config: bad_cfg.clone(),
        chosen_pp_tps: 100.0,
        chosen_tg_tps: 30.0,
        tg_improvement_percent: 0.0,
        pp_improvement_percent: 0.0,
        tg_delta_vs_defaults_percent: None,
        pp_delta_vs_defaults_percent: None,
        tg_delta_vs_heuristic_percent: 0.0,
        pp_delta_vs_heuristic_percent: 0.0,
        defaults_were_already_best: false,
        heuristic_was_already_best: true,
        profiles: Vec::new(),
        trials: Vec::new(),
        alternatives: Vec::new(),
        warnings: Vec::new(),
    };
    let mut cache = BenchCacheStore::new();
    cache.upsert(key.clone(), bad_report);
    assert!(
        cache.validate().is_err(),
        "BenchCacheStore with invalid host config must fail validation"
    );

    // Checkpoint with invalid baseline_config or non-positive speed must fail validate().
    let bad_cp = TunerCheckpoint {
        schema: TUNER_CHECKPOINT_SCHEMA_V2.to_owned(),
        cache_key: key,
        model_path: "m.gguf".to_owned(),
        binary_path: "llama-bench".to_owned(),
        options: TunerOptions::default(),
        created_at_unix_ms: 1,
        updated_at_unix_ms: 2,
        elapsed_ms: 10,
        defaults_attempted: true,
        seed_attempted: false,
        defaults_config: None,
        defaults_measurement: None,
        baseline_config: Some(bad_cfg.clone()),
        baseline_measurement: Some(BenchMeasurement {
            pp_tokens_per_sec: 100.0,
            tg_tokens_per_sec: -5.0,
            pp_samples: vec![100.0],
            tg_samples: vec![-5.0],
            repetitions: 1,
            n_prompt: 512,
            n_gen: 128,
            warmup_discarded: true,
            elapsed_ms: 10,
            throttling_detected: false,
            build_number: None,
            build_commit: None,
            backends: None,
        }),
        current_best_config: Some(bad_cfg),
        current_best_measurement: None,
        current_step_index: 0,
        completed_trials: Vec::new(),
        tested_signatures: Vec::new(),
        oom_ngl_ceiling: None,
        last_ok_ngl: None,
        step3_batch_done: false,
        warnings: Vec::new(),
    };
    assert!(
        bad_cp.validate().is_err(),
        "TunerCheckpoint with invalid config/speed must fail validation"
    );
}

#[test]
fn oom_detection_avoids_benign_memory_allocation_logs_and_trials_have_per_trial_cap() {
    assert!(
        !is_oom_output(
            "ggml_vulkan: memory allocation aligned to 256 bytes",
            "[{\"avg_ts\": 50.0}]"
        ),
        "benign informational log containing 'memory allocation' must not trigger OOM"
    );
    assert!(is_oom_output("error: memory allocation failed", ""));

    // Verify per-trial timeout cap (<= 120s) even when total budget is 600s,
    // and that a single candidate timeout does not abort the whole session.
    struct CapCheckRunner {
        caps: BenchCapabilities,
        max_seen_budget: std::sync::Mutex<Duration>,
        timed_out_once: std::sync::atomic::AtomicBool,
    }
    impl BenchRunner for CapCheckRunner {
        fn capabilities(&self) -> &BenchCapabilities {
            &self.caps
        }
        fn run_bench(
            &self,
            params: &BenchRunParams,
            remaining_budget: Duration,
        ) -> Result<BenchMeasurement, BenchFailureKind> {
            let mut guard = self.max_seen_budget.lock().unwrap();
            if remaining_budget > *guard {
                *guard = remaining_budget;
            }
            drop(guard);

            // Timeout on the first non-baseline candidate only.
            if params.threads == Some(2)
                && !self
                    .timed_out_once
                    .swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                return Err(BenchFailureKind::Timeout);
            }
            Ok(BenchMeasurement {
                pp_tokens_per_sec: 150.0,
                tg_tokens_per_sec: 40.0,
                pp_samples: vec![150.0],
                tg_samples: vec![40.0],
                repetitions: 1,
                n_prompt: 128,
                n_gen: 64,
                warmup_discarded: true,
                elapsed_ms: 5,
                throttling_detected: false,
                build_number: None,
                build_commit: None,
                backends: None,
            })
        }
        fn is_cancelled(&self) -> bool {
            false
        }
    }

    let hw = sample_hw(PowerState::Ac, Some(8));
    let model = sample_model();
    let runner = CapCheckRunner {
        caps: BenchCapabilities::default(),
        max_seen_budget: std::sync::Mutex::new(Duration::ZERO),
        timed_out_once: std::sync::atomic::AtomicBool::new(false),
    };
    let input = TunerInput {
        hardware: &hw,
        model: &model,
        supported_server_flags: None,
        engine_version: Some("b13091"),
        binary_path: Path::new("llama-bench.exe"),
        options: TunerOptions {
            time_budget_secs: 600,
            ..TunerOptions::default()
        },
        cache_path: None,
        checkpoint_path: None,
    };

    let outcome = run_autotune(&input, &runner, |_| {}).expect("autotune completes");
    let max_seen = *runner.max_seen_budget.lock().unwrap();
    assert!(
        max_seen <= Duration::from_secs(DEFAULT_TRIAL_TIMEOUT_SECS),
        "standard workload per-trial budget must be capped at {DEFAULT_TRIAL_TIMEOUT_SECS}s, saw {max_seen:?}"
    );
    match outcome {
        TunerOutcome::Completed(report) => {
            assert!(
                !report.budget_exhausted,
                "single candidate timeout should not exhaust total 600s budget"
            );
        }
        TunerOutcome::Cancelled { .. } => panic!("unexpected cancel"),
    }
}

#[test]
fn gpu_layers_oom_backoff_midpoint_does_not_overflow() {
    let mut hw = sample_hw(PowerState::Ac, None);
    hw.gpus.push(GpuInfo {
        name: "Integrated GPU".to_owned(),
        vendor: Some("AMD".to_owned()),
        kind: GpuKind::Integrated,
        vram_total_bytes: Detected::known(2 * 1024 * 1024 * 1024),
        vram_free_bytes: Detected::unknown("shared"),
        shared_memory_bytes: Detected::known(16 * 1024 * 1024 * 1024),
        backend: Detected::known("vulkan".to_owned()),
        engine_device_id: Some("Vulkan0".to_owned()),
        source: GpuSource::Merged,
    });
    let mut model = sample_model();
    // Force huge n_layer (> u32::MAX / 2) on an iGPU where suggested_gpu_layers is None
    // so last_ok_ngl + ngl would overflow u32 during OOM backoff.
    model.metadata.n_layer = 3_000_000_000;
    model.metadata.n_head_kv = 1;
    model.metadata.key_length = Some(1);
    model.metadata.value_length = Some(1);
    model.metadata.context_length = 1;
    model.file_size_bytes = 64 * 1024 * 1024;

    let runner = MockBenchRunner {
        caps: BenchCapabilities {
            version: Some("b13091".to_owned()),
            backends: vec!["vulkan".to_owned()],
            has_no_warmup: true,
            ..BenchCapabilities::default()
        },
        cancelled: AtomicBool::new(false),
        calls: RefCell::new(Vec::new()),
        oom_above_ngl: Some(2_000_000_000),
        cancel_after_calls: None,
        heuristic_best: false,
        throttling: false,
    };
    let input = TunerInput {
        hardware: &hw,
        model: &model,
        supported_server_flags: None,
        engine_version: Some("b13091"),
        binary_path: Path::new("llama-bench.exe"),
        options: TunerOptions::default(),
        cache_path: None,
        checkpoint_path: None,
    };

    let outcome = run_autotune(&input, &runner, |_| {}).expect("autotune must not panic");
    assert!(matches!(outcome, TunerOutcome::Completed(_)));
}

#[test]
fn parses_llama_bench_jsonl_bracketed_logs_and_extreme_median() {
    let jsonl = "\
[Vulkan] device 0 selected\n\
{\"build_number\":13091,\"n_prompt\":512,\"n_gen\":0,\"avg_ts\":210.0,\"samples_ts\":[208.0,210.0,212.0]}\n\
{\"build_number\":13091,\"n_prompt\":0,\"n_gen\":128,\"avg_ts\":55.0,\"samples_ts\":[54.0,55.0,56.0]}\n";
    let m_jsonl = parse_llama_bench_json(jsonl).expect("JSONL with samples_ts must parse");
    assert!((m_jsonl.pp_tokens_per_sec - 210.0).abs() < 1e-6);
    assert!((m_jsonl.tg_tokens_per_sec - 55.0).abs() < 1e-6);

    let bracketed_json = "\
[Vulkan] init device 0\n\
[\n\
  {\"n_prompt\":512,\"n_gen\":0,\"avg_ts\":300.0,\"samples_ts\":[299.0,301.0]},\n\
  {\"n_prompt\":0,\"n_gen\":128,\"avg_ts\":62.0,\"samples_ts\":[61.0,63.0]}\n\
]\n\
[Vulkan] cleanup complete\n";
    let m_json = parse_llama_bench_json(bracketed_json)
        .expect("JSON array surrounded by bracketed logs must parse");
    assert!((m_json.pp_tokens_per_sec - 300.0).abs() < 1e-6);
    assert!((m_json.tg_tokens_per_sec - 62.0).abs() < 1e-6);

    let extreme = compute_median(&[f64::MAX, f64::MAX]).expect("median of f64::MAX");
    assert!(
        extreme.is_finite(),
        "compute_median must not overflow to infinity, got {extreme}"
    );

    let mut cfg_a = EngineConfig::new("m.gguf");
    let mut cfg_b = EngineConfig::new("m.gguf");
    cfg_b.cpu_moe = true;
    assert_ne!(
        config_bench_signature(&cfg_a),
        config_bench_signature(&cfg_b),
        "config_bench_signature must distinguish cpu_moe"
    );
    cfg_a.override_tensors = vec![".ffn_up=CPU".to_owned()];
    assert_ne!(
        config_bench_signature(&cfg_a),
        config_bench_signature(&EngineConfig::new("m.gguf")),
        "config_bench_signature must distinguish override_tensors"
    );

    // Verify cpu_moe translates to -ncmoe <n_layer> on b13091 (lacks --cpu-moe)
    // and --cpu-moe on builds that advertise it.
    let caps_b13091 = BenchCapabilities::from_help(
        REAL_BENCH_HELP_B13091,
        Some("13091".to_owned()),
        vec!["vulkan".to_owned()],
    );
    let workload = BenchWorkload {
        n_prompt: 512,
        n_gen: 128,
        repetitions: 3,
        extended_for_throttling: false,
    };
    let params_moe = BenchRunParams::from_config_with_layers(&cfg_b, &workload, Some(32));
    assert!(params_moe.cpu_moe);
    let args_b13091 = build_llama_bench_args(&params_moe, Some(&caps_b13091), false);
    assert!(
        args_b13091.windows(2).any(|w| w == ["-ncmoe", "32"]),
        "b13091 llama-bench should fall back to -ncmoe 32 for cpu_moe, got {args_b13091:?}"
    );

    let caps_with_cmoe = BenchCapabilities::from_help(
        "-m, --model FNAME\n-cmoe, --cpu-moe\n-ncmoe, --n-cpu-moe N\n",
        Some("14000".to_owned()),
        vec!["cuda".to_owned()],
    );
    let args_cmoe = build_llama_bench_args(&params_moe, Some(&caps_with_cmoe), false);
    assert!(
        args_cmoe.contains(&"--cpu-moe".to_owned()),
        "should emit --cpu-moe when advertised, got {args_cmoe:?}"
    );

    // Verify run_autotune passes cpu_moe=true into BenchRunParams for MoE models on 8 GiB GPU
    // when system RAM fits the CPU-offloaded expert weights.
    let mut hw = sample_hw(PowerState::Ac, Some(8));
    hw.ram.total_bytes = Detected::known(64 * 1024 * 1024 * 1024);
    hw.ram.available_bytes = Detected::known(48 * 1024 * 1024 * 1024);
    let mut moe_model = sample_model();
    moe_model.file_size_bytes = 26 * 1024 * 1024 * 1024;
    moe_model.metadata.n_layer = 32;
    moe_model.metadata.expert_count = Some(8);
    moe_model.metadata.expert_used_count = Some(2);
    let runner = MockBenchRunner {
        caps: caps_b13091,
        cancelled: AtomicBool::new(false),
        calls: RefCell::new(Vec::new()),
        oom_above_ngl: None,
        cancel_after_calls: None,
        heuristic_best: true,
        throttling: false,
    };
    let input = TunerInput {
        hardware: &hw,
        model: &moe_model,
        supported_server_flags: None,
        engine_version: Some("13091"),
        binary_path: Path::new("llama-bench.exe"),
        options: TunerOptions::default(),
        cache_path: None,
        checkpoint_path: None,
    };
    let _ = run_autotune(&input, &runner, |_| {}).expect("MoE autotune");
    let calls = runner.calls.borrow();
    assert!(calls.len() >= 2);
    // First call is pure llama.cpp defaults (D10: no tuning flags); all subsequent MoE trials
    // preserve cpu_moe=true and fallback_cpu_moe_layers=Some(32).
    assert!(!calls[0].cpu_moe);
    assert!(
        calls[1..]
            .iter()
            .all(|c| c.cpu_moe && c.fallback_cpu_moe_layers == Some(32)),
        "all non-defaults MoE trials should preserve cpu_moe=true and fallback_cpu_moe_layers=Some(32)"
    );
}

#[test]
fn step_search_avoids_order_bias_ubatch_contamination_drift_and_misclassified_noise() {
    struct StepOrderRunner {
        caps: BenchCapabilities,
        calls: RefCell<Vec<BenchRunParams>>,
    }

    impl BenchRunner for StepOrderRunner {
        fn capabilities(&self) -> &BenchCapabilities {
            &self.caps
        }

        fn run_bench(
            &self,
            params: &BenchRunParams,
            _remaining_budget: Duration,
        ) -> Result<BenchMeasurement, BenchFailureKind> {
            self.calls.borrow_mut().push(params.clone());
            let t = params.threads.unwrap_or(6);
            let b = params.batch_size.unwrap_or(2048);
            let ub = params.ubatch_size.unwrap_or(512);
            let fa = params.flash_attn.unwrap_or(FlashAttnMode::On);

            let (mut tg, mut pp) = match t {
                3 => (103.5, 200.0),
                12 => (106.4, 200.0),
                _ => (100.0, 200.0),
            };

            if b == 128 {
                pp = 210.0;
                tg *= 0.98;
            } else if b == 512 && ub == 512 {
                pp = 230.0;
                tg *= 0.98;
            } else if b == 512 && ub == 128 {
                pp = 190.0;
            }

            if b == 512 && ub == 256 {
                pp = 260.0;
                tg *= 0.96;
            }

            if fa == FlashAttnMode::Off {
                tg *= 0.50;
                pp *= 1.001;
            }

            Ok(BenchMeasurement {
                pp_tokens_per_sec: pp,
                tg_tokens_per_sec: tg,
                pp_samples: vec![pp, pp, pp],
                tg_samples: vec![tg, tg, tg],
                repetitions: 3,
                n_prompt: params.n_prompt,
                n_gen: params.n_gen,
                warmup_discarded: true,
                elapsed_ms: 10,
                throttling_detected: false,
                build_number: Some(13091),
                build_commit: None,
                backends: Some("CPU".to_owned()),
            })
        }

        fn is_cancelled(&self) -> bool {
            false
        }
    }

    let hw = sample_hw(PowerState::Ac, None);
    let model = sample_model();
    let caps = BenchCapabilities::from_help(
        REAL_BENCH_HELP_B13091,
        Some("b13091".to_owned()),
        vec!["cpu".to_owned()],
    );
    let runner = StepOrderRunner {
        caps,
        calls: RefCell::new(Vec::new()),
    };
    let input = TunerInput {
        hardware: &hw,
        model: &model,
        supported_server_flags: None,
        engine_version: Some("b13091"),
        binary_path: Path::new("llama-bench.exe"),
        options: TunerOptions::default(),
        cache_path: None,
        checkpoint_path: None,
    };
    let TunerOutcome::Completed(report) = run_autotune(&input, &runner, |_| {}).expect("run")
    else {
        panic!("expected completion");
    };

    assert_eq!(
        report.chosen_config.threads,
        Some(12),
        "t=12 (+6.4%) must win over t=3 (+3.5%)"
    );

    let fa_off_trial = report
        .trials
        .iter()
        .find(|t| t.step == TunerStep::FlashAttn && t.config.flash_attn == Some(FlashAttnMode::Off))
        .expect("fa=off trial");
    assert_eq!(
        fa_off_trial.outcome,
        TrialOutcome::RejectedSlower,
        "-50% tg with +0.1% pp must be RejectedSlower, not RejectedNoise"
    );

    let b128_trial = report
        .trials
        .iter()
        .find(|t| t.step == TunerStep::BatchSize && t.config.batch_size == Some(128))
        .expect("b=128 trial");
    assert_eq!(
        b128_trial.config.ubatch_size,
        Some(128),
        "b=128 must clamp implicit/explicit ubatch to 128"
    );
    let b512_trial = report
        .trials
        .iter()
        .find(|t| t.step == TunerStep::BatchSize && t.config.batch_size == Some(512))
        .expect("b=512 trial");
    assert_ne!(
        b512_trial.config.ubatch_size,
        Some(128),
        "b=512 must keep entry ubatch without contamination from b=128"
    );
    assert_eq!(report.chosen_config.batch_size, Some(512));

    assert_ne!(
        report.chosen_config.ubatch_size,
        Some(256),
        "cumulative tg drop below 97% of peak tg must be rejected"
    );

    let lc = report
        .profiles
        .iter()
        .find(|p| p.profile.goal == OptimizationGoal::LongContext)
        .expect("long context profile");
    assert!(
        lc.estimated_only,
        "LongContext profile mutated cache_type_k/v and mlock/no_mmap without measuring -> estimated_only must be true"
    );
}

#[test]
fn kv_signature_normalizes_none_and_f16_and_baseline_oom_backs_off_igpu_none_ngl() {
    let mut a = EngineConfig::new("m.gguf");
    let mut b = EngineConfig::new("m.gguf");
    a.cache_type_k = None;
    a.cache_type_v = None;
    b.cache_type_k = Some(KvCacheType::F16);
    b.cache_type_v = Some(KvCacheType::F16);
    assert_eq!(
        config_bench_signature(&a),
        config_bench_signature(&b),
        "None and Some(F16) KV cache must share the same bench signature"
    );

    struct IgpuOomRunner {
        caps: BenchCapabilities,
        calls: RefCell<Vec<BenchRunParams>>,
    }
    impl BenchRunner for IgpuOomRunner {
        fn capabilities(&self) -> &BenchCapabilities {
            &self.caps
        }
        fn run_bench(
            &self,
            params: &BenchRunParams,
            _rem: Duration,
        ) -> Result<BenchMeasurement, BenchFailureKind> {
            self.calls.borrow_mut().push(params.clone());
            if params.gpu_layers.is_none() || params.gpu_layers.unwrap_or(0) > 0 {
                return Err(BenchFailureKind::OutOfMemory {
                    detail: "vk::OutOfDeviceMemoryError".to_owned(),
                });
            }
            Ok(BenchMeasurement {
                pp_tokens_per_sec: 120.0,
                tg_tokens_per_sec: 30.0,
                pp_samples: vec![120.0],
                tg_samples: vec![30.0],
                repetitions: 1,
                n_prompt: params.n_prompt,
                n_gen: params.n_gen,
                warmup_discarded: true,
                elapsed_ms: 10,
                throttling_detected: false,
                build_number: None,
                build_commit: None,
                backends: Some("Vulkan".to_owned()),
            })
        }
        fn is_cancelled(&self) -> bool {
            false
        }
    }

    let mut hw = sample_hw(PowerState::Ac, None);
    hw.gpus.push(GpuInfo {
        name: "AMD Radeon Integrated".to_owned(),
        vendor: Some("AMD".to_owned()),
        kind: GpuKind::Integrated,
        vram_total_bytes: Detected::known(2 * 1024 * 1024 * 1024),
        vram_free_bytes: Detected::unknown("shared"),
        shared_memory_bytes: Detected::known(16 * 1024 * 1024 * 1024),
        backend: Detected::known("vulkan".to_owned()),
        engine_device_id: Some("Vulkan0".to_owned()),
        source: GpuSource::Merged,
    });
    let mut model = sample_model();
    model.metadata.context_length = 256;
    let caps = BenchCapabilities::from_help(
        REAL_BENCH_HELP_B13091,
        Some("b13091".to_owned()),
        vec!["vulkan".to_owned()],
    );
    let runner = IgpuOomRunner {
        caps,
        calls: RefCell::new(Vec::new()),
    };
    let input = TunerInput {
        hardware: &hw,
        model: &model,
        supported_server_flags: None,
        engine_version: Some("b13091"),
        binary_path: Path::new("llama-bench.exe"),
        options: TunerOptions::default(),
        cache_path: None,
        checkpoint_path: None,
    };
    let TunerOutcome::Completed(report) =
        run_autotune(&input, &runner, |_| {}).expect("iGPU baseline OOM must recover to ngl=0")
    else {
        panic!("expected completion");
    };
    assert_eq!(report.baseline_config.gpu_layers, Some(0));
    let light = report
        .profiles
        .iter()
        .find(|p| p.profile.goal == OptimizationGoal::Lightweight)
        .expect("lightweight profile");
    assert!(light.profile.config.batch_size.unwrap_or(0) <= 256);
    assert!(light.profile.config.ubatch_size.unwrap_or(0) <= 256);
}

#[test]
fn cache_key_isolates_backends_kv_policy_and_length_prefixed_digest() {
    let dir = std::env::temp_dir().join(format!("speedia_tuner_cache_iso_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create dir");
    let cache_path = dir.join("bench_cache.json");

    // Same DXGI hardware (no engine backend in hardware yet) and same engine version "b13091",
    // first run with CPU llama-bench, second run with Vulkan llama-bench -> MUST NOT collide!
    let hw = sample_hw(PowerState::Ac, None);
    let model = sample_model();

    let cpu_caps = BenchCapabilities::from_help(
        REAL_BENCH_HELP_B13091,
        Some("b13091".to_owned()),
        vec!["cpu".to_owned()],
    );
    let cpu_runner = MockBenchRunner::new(cpu_caps);
    let input_cpu = TunerInput {
        hardware: &hw,
        model: &model,
        supported_server_flags: None,
        engine_version: Some("b13091"),
        binary_path: Path::new("cpu/llama-bench.exe"),
        options: TunerOptions::default(),
        cache_path: Some(cache_path.clone()),
        checkpoint_path: None,
    };
    let TunerOutcome::Completed(rep_cpu) =
        run_autotune(&input_cpu, &cpu_runner, |_| {}).expect("cpu run")
    else {
        panic!("expected completion");
    };
    assert!(!rep_cpu.from_cache);

    let vulkan_caps = BenchCapabilities::from_help(
        REAL_BENCH_HELP_B13091,
        Some("b13091".to_owned()),
        vec!["vulkan".to_owned()],
    );
    let vulkan_runner = MockBenchRunner::new(vulkan_caps);
    let input_vulkan = TunerInput {
        binary_path: Path::new("vulkan/llama-bench.exe"),
        ..input_cpu
    };
    let TunerOutcome::Completed(rep_vulkan) =
        run_autotune(&input_vulkan, &vulkan_runner, |_| {}).expect("vulkan run")
    else {
        panic!("expected completion");
    };
    assert!(
        !rep_vulkan.from_cache,
        "Vulkan llama-bench must NOT collide with cached CPU llama-bench of same version"
    );

    // A cached report with allow_kv_quality_loss=true must NOT match find_for_environment(..., false).
    let mut store = BenchCacheStore::new();
    let key_kv_loss = BenchCacheKey::build(&model, Some("b13091"), &hw, true);
    let mut rep_kv = *rep_cpu;
    rep_kv.cache_key = key_kv_loss.clone();
    rep_kv.cache_key_digest = key_kv_loss.digest();
    store.upsert(key_kv_loss, rep_kv);
    let probe_no_loss = BenchCacheKey::build(&model, Some("b13091"), &hw, false);
    assert!(
        store.find_for_environment(&probe_no_loss).is_none(),
        "find_for_environment(allow_kv_quality_loss=false) must not return an entry with allow_kv_quality_loss=true"
    );

    // Digest must resist delimiter collisions across adjacent string fields.
    let mut k1 = BenchCacheKey::build(&model, Some("b|1"), &hw, false);
    k1.quantization = "Q4".to_owned();
    let mut k2 = BenchCacheKey::build(&model, Some("1"), &hw, false);
    k2.quantization = "Q4|b".to_owned();
    assert_ne!(k1.digest(), k2.digest());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn checkpoint_resume_checks_binary_and_options_and_recovers_exhausted_budget() {
    let dir = std::env::temp_dir().join(format!("speedia_tuner_cp_compat_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create dir");
    let cp_path = dir.join("tuner_checkpoint.json");

    let hw = sample_hw(PowerState::Ac, Some(8));
    let model = sample_model();
    let caps = BenchCapabilities::from_help(
        REAL_BENCH_HELP_B13091,
        Some("b13091".to_owned()),
        vec!["cuda".to_owned()],
    );

    let mut r1 = MockBenchRunner::new(caps.clone());
    r1.cancel_after_calls = Some(2);
    let input1 = TunerInput {
        hardware: &hw,
        model: &model,
        supported_server_flags: None,
        engine_version: Some("b13091"),
        binary_path: Path::new("dir_a/llama-bench.exe"),
        options: TunerOptions {
            time_budget_secs: 60,
            ..TunerOptions::default()
        },
        cache_path: None,
        checkpoint_path: Some(cp_path.clone()),
    };
    let TunerOutcome::Cancelled { mut checkpoint } =
        run_autotune(&input1, &r1, |_| {}).expect("cancel")
    else {
        panic!("expected cancel");
    };
    // Simulate a previously budget-exhausted checkpoint (elapsed_ms >= 60_000).
    checkpoint.elapsed_ms = 90_000;
    checkpoint
        .save_to_path(&cp_path)
        .expect("save exhausted cp");

    // 1. Resuming with a DIFFERENT binary_path must NOT resume the stale checkpoint.
    let r_diff = MockBenchRunner::new(caps.clone());
    let mut saw_resumed = false;
    let input_diff_bin = TunerInput {
        hardware: &hw,
        model: &model,
        supported_server_flags: None,
        engine_version: Some("b13091"),
        binary_path: Path::new("dir_b/llama-bench.exe"),
        options: TunerOptions {
            resume: true,
            time_budget_secs: 60,
            ..TunerOptions::default()
        },
        cache_path: None,
        checkpoint_path: Some(cp_path.clone()),
    };
    let _ = run_autotune(&input_diff_bin, &r_diff, |ev| {
        if ev.resumed_from_checkpoint {
            saw_resumed = true;
        }
    })
    .expect("fresh run with different binary");
    assert!(
        !saw_resumed,
        "checkpoint from dir_a/llama-bench.exe must not be resumed for dir_b/llama-bench.exe"
    );

    // 2. Re-save exhausted checkpoint and resume with MATCHING binary & options:
    //    must resume AND execute remaining trials instead of finishing with budget_exhausted=true.
    checkpoint
        .save_to_path(&cp_path)
        .expect("re-save exhausted cp");
    let r_same = MockBenchRunner::new(caps);
    let mut resumed_seen = false;
    let input_same = TunerInput {
        hardware: &hw,
        model: &model,
        supported_server_flags: None,
        engine_version: Some("b13091"),
        binary_path: Path::new("dir_a/llama-bench.exe"),
        options: TunerOptions {
            resume: true,
            time_budget_secs: 60,
            ..TunerOptions::default()
        },
        cache_path: None,
        checkpoint_path: Some(cp_path.clone()),
    };
    let TunerOutcome::Completed(rep) = run_autotune(&input_same, &r_same, |ev| {
        if ev.resumed_from_checkpoint {
            resumed_seen = true;
        }
    })
    .expect("resume exhausted checkpoint") else {
        panic!("expected completion");
    };
    assert!(resumed_seen, "compatible checkpoint should be resumed");
    assert!(
        !rep.budget_exhausted,
        "resuming a previously budget-exhausted checkpoint should get a fresh session budget"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn enforces_exact_three_percent_threshold_budget_exhaustion_and_step2_oom_bisection() {
    use std::sync::atomic::AtomicUsize;

    struct FnBenchRunner<F> {
        caps: BenchCapabilities,
        calls: AtomicUsize,
        handler: F,
    }
    impl<F> FnBenchRunner<F>
    where
        F: Fn(&BenchRunParams, usize) -> Result<BenchMeasurement, BenchFailureKind>,
    {
        fn new(caps: BenchCapabilities, handler: F) -> Self {
            Self {
                caps,
                calls: AtomicUsize::new(0),
                handler,
            }
        }
    }
    impl<F> BenchRunner for FnBenchRunner<F>
    where
        F: Fn(&BenchRunParams, usize) -> Result<BenchMeasurement, BenchFailureKind>,
    {
        fn capabilities(&self) -> &BenchCapabilities {
            &self.caps
        }
        fn run_bench(
            &self,
            params: &BenchRunParams,
            _remaining_budget: Duration,
        ) -> Result<BenchMeasurement, BenchFailureKind> {
            let call = self.calls.fetch_add(1, Ordering::Relaxed) + 1;
            (self.handler)(params, call)
        }
        fn is_cancelled(&self) -> bool {
            false
        }
    }

    let hw = sample_hw(PowerState::Ac, Some(8));
    let model = sample_model();
    let caps = BenchCapabilities::from_help(
        "  -t, --threads N\n  -ngl, --n-gpu-layers N\n  -b, --batch-size N\n  -ub, --ubatch-size N\n  -fa, --flash-attn 0|1\n  -ctk, --cache-type-k TYPE\n  -ctv, --cache-type-v TYPE\n",
        Some("b13091".to_owned()),
        vec!["Vulkan".to_owned()],
    );

    let make_meas = |tg: f64, pp: f64, backends: &str| BenchMeasurement {
        pp_tokens_per_sec: pp,
        tg_tokens_per_sec: tg,
        pp_samples: vec![pp],
        tg_samples: vec![tg],
        repetitions: 1,
        n_prompt: 128,
        n_gen: 64,
        warmup_discarded: false,
        elapsed_ms: 5,
        throttling_detected: false,
        build_number: Some(13091),
        build_commit: None,
        backends: Some(backends.to_owned()),
    };

    // 1. Exact 3% threshold: +2.9% -> RejectedNoise, +3.0% -> Accepted.
    let baseline_t = suggest_config(
        &hw,
        Some(&model),
        OptimizationGoal::Fast,
        None,
        "127.0.0.1",
        8080,
    )
    .config
    .threads
    .unwrap_or(8);
    let non_base_threads: Vec<u32> = thread_candidates(&hw)
        .into_iter()
        .filter(|&t| t != baseline_t)
        .collect();
    let noise_t = non_base_threads[0];
    let accept_t = non_base_threads[1];
    let runner_thresh = FnBenchRunner::new(caps.clone(), move |p, _| {
        let tg = if p.threads == Some(noise_t) {
            10.29 // +2.9% -> noise
        } else if p.threads == Some(accept_t) {
            10.30 // +3.0% -> accepted
        } else {
            10.0
        };
        Ok(make_meas(tg, 100.0, "Vulkan"))
    });
    let input_thresh = TunerInput {
        hardware: &hw,
        model: &model,
        supported_server_flags: None,
        engine_version: Some("b13091"),
        binary_path: Path::new("llama-bench.exe"),
        options: TunerOptions {
            time_budget_secs: 60,
            ..TunerOptions::default()
        },
        cache_path: None,
        checkpoint_path: None,
    };
    let TunerOutcome::Completed(rep) =
        run_autotune(&input_thresh, &runner_thresh, |_| {}).expect("threshold run")
    else {
        panic!("expected completion");
    };
    let t_noise = rep
        .trials
        .iter()
        .find(|t| t.step == TunerStep::Threads && t.config.threads == Some(noise_t))
        .expect("noise thread trial");
    assert_eq!(t_noise.outcome, TrialOutcome::RejectedNoise);
    let t_accept = rep
        .trials
        .iter()
        .find(|t| t.step == TunerStep::Threads && t.config.threads == Some(accept_t))
        .expect("accept thread trial");
    assert_eq!(t_accept.outcome, TrialOutcome::Accepted);
    assert_eq!(rep.chosen_config.threads, Some(accept_t));

    // 2. Step 2 multi-step OOM bisection backoff:
    //    Baseline (-ngl 29) OOMs -> baseline backoff (-ngl 14) succeeds with ceiling=29;
    //    Step 2 tries midpoint 21 -> OOMs inside Step 2 -> bisects 14..21 -> lands on 17!
    let runner_oom = FnBenchRunner::new(caps.clone(), |p, _| {
        let ngl = p.gpu_layers.unwrap_or(0);
        if ngl >= 18 {
            return Err(BenchFailureKind::OutOfMemory {
                detail: "CUDA out of memory".to_owned(),
            });
        }
        let tg = if ngl == 0 { 10.0 } else { 15.0 + ngl as f64 };
        Ok(make_meas(tg, 100.0, "CUDA"))
    });
    let TunerOutcome::Completed(rep_oom) =
        run_autotune(&input_thresh, &runner_oom, |_| {}).expect("oom bisection run")
    else {
        panic!("expected completion");
    };
    assert!(
        rep_oom
            .trials
            .iter()
            .any(|t| t.step == TunerStep::GpuLayers && t.outcome == TrialOutcome::OutOfMemory),
        "expected Step 2 OOM trial"
    );
    let chosen_ngl = rep_oom.chosen_config.gpu_layers.unwrap_or(0);
    assert!(
        (15..18).contains(&chosen_ngl),
        "expected Step 2 bisection to find valid ngl in 15..18 (above baseline backoff 14), got {chosen_ngl}"
    );

    // 3. Budget exhaustion finalizes cleanly with best measured config and warning.
    let input_budget = TunerInput {
        options: TunerOptions {
            time_budget_secs: 5,
            ..TunerOptions::default()
        },
        ..input_thresh
    };
    let runner_budget = FnBenchRunner::new(caps, |_, call| {
        if call == 1 {
            Ok(make_meas(18.0, 120.0, "CPU"))
        } else {
            std::thread::sleep(Duration::from_millis(5_050));
            Err(BenchFailureKind::Timeout)
        }
    });
    let TunerOutcome::Completed(rep_budget) =
        run_autotune(&input_budget, &runner_budget, |_| {}).expect("budget run")
    else {
        panic!("expected completion on budget exhaustion");
    };
    assert!(rep_budget.budget_exhausted);
    assert!(
        rep_budget
            .warnings
            .iter()
            .any(|w| w.contains("Time budget")),
        "expected time budget warning, got: {:?}",
        rep_budget.warnings
    );
}

#[test]
fn budget_exhaustion_persists_step_winner_for_resume() {
    use std::sync::{Mutex, atomic::AtomicUsize};

    struct FnBenchRunner<F> {
        caps: BenchCapabilities,
        calls: AtomicUsize,
        handler: F,
    }
    impl<F> FnBenchRunner<F>
    where
        F: Fn(&BenchRunParams, usize) -> Result<BenchMeasurement, BenchFailureKind>,
    {
        fn new(caps: BenchCapabilities, handler: F) -> Self {
            Self {
                caps,
                calls: AtomicUsize::new(0),
                handler,
            }
        }
    }
    impl<F> BenchRunner for FnBenchRunner<F>
    where
        F: Fn(&BenchRunParams, usize) -> Result<BenchMeasurement, BenchFailureKind>,
    {
        fn capabilities(&self) -> &BenchCapabilities {
            &self.caps
        }
        fn run_bench(
            &self,
            params: &BenchRunParams,
            _remaining_budget: Duration,
        ) -> Result<BenchMeasurement, BenchFailureKind> {
            let call = self.calls.fetch_add(1, Ordering::Relaxed) + 1;
            (self.handler)(params, call)
        }
        fn is_cancelled(&self) -> bool {
            false
        }
    }

    let dir = std::env::temp_dir().join(format!(
        "speedia_tuner_budget_winner_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create dir");
    let cp_path = dir.join("tuner_checkpoint.json");
    let hw = sample_hw(PowerState::Ac, Some(8));
    let model = sample_model();
    let caps = BenchCapabilities::from_help(
        "  -t, --threads N\n  -ngl, --n-gpu-layers N\n  -b, --batch-size N\n  -ub, --ubatch-size N\n  -fa, --flash-attn 0|1\n  -ctk, --cache-type-k TYPE\n  -ctv, --cache-type-v TYPE\n",
        Some("b13091".to_owned()),
        vec!["Vulkan".to_owned()],
    );
    let make_meas = |tg: f64, pp: f64| BenchMeasurement {
        pp_tokens_per_sec: pp,
        tg_tokens_per_sec: tg,
        pp_samples: vec![pp],
        tg_samples: vec![tg],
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

    let baseline_t = suggest_config(
        &hw,
        Some(&model),
        OptimizationGoal::Fast,
        None,
        "127.0.0.1",
        8080,
    )
    .config
    .threads
    .unwrap_or(6);
    let non_base_threads: Vec<u32> = thread_candidates(&hw)
        .into_iter()
        .filter(|&t| t != baseline_t)
        .collect();
    let winner_t = non_base_threads[0];
    let timeout_t = non_base_threads[1];

    let runner1 = FnBenchRunner::new(caps.clone(), move |p, _| {
        if p.threads == Some(winner_t) {
            Ok(make_meas(15.0, 120.0))
        } else if p.threads == Some(timeout_t) {
            std::thread::sleep(Duration::from_millis(5_050));
            Err(BenchFailureKind::Timeout)
        } else {
            Ok(make_meas(10.0, 100.0))
        }
    });
    let input1 = TunerInput {
        hardware: &hw,
        model: &model,
        supported_server_flags: None,
        engine_version: Some("b13091"),
        binary_path: Path::new("llama-bench.exe"),
        options: TunerOptions {
            time_budget_secs: 5,
            ..TunerOptions::default()
        },
        cache_path: None,
        checkpoint_path: Some(cp_path.clone()),
    };
    let TunerOutcome::Completed(rep1) =
        run_autotune(&input1, &runner1, |_| {}).expect("first run with budget exhaustion")
    else {
        panic!("expected completion on budget exhaustion");
    };
    assert!(rep1.budget_exhausted);
    assert_eq!(rep1.chosen_config.threads, Some(winner_t));

    let (saved_cp, warn) = TunerCheckpoint::load_or_quarantine(&cp_path);
    assert!(warn.is_none(), "unexpected checkpoint warning: {warn:?}");
    let saved_cp = saved_cp.expect("checkpoint should remain on budget exhaustion");
    assert_eq!(
        saved_cp
            .current_best_config
            .as_ref()
            .and_then(|c| c.threads),
        Some(winner_t),
        "checkpoint on disk must persist the Step 1 winner when budget exhausts"
    );

    let winner_trial_cfg = rep1
        .trials
        .iter()
        .find(|t| t.step == TunerStep::Threads && t.config.threads == Some(winner_t))
        .expect("winner trial recorded")
        .config
        .clone();
    let winner_params = BenchRunParams::from_config_with_layers(
        &winner_trial_cfg,
        &BenchWorkload::for_hardware(&hw, &input1.options),
        Some(model.metadata.n_layer),
    );

    let seen_params = Mutex::new(Vec::new());
    let runner2 = FnBenchRunner::new(caps, |p, _| {
        seen_params
            .lock()
            .expect("seen_params lock")
            .push(p.clone());
        Ok(make_meas(10.0, 100.0))
    });
    let input2 = TunerInput {
        options: TunerOptions {
            resume: true,
            time_budget_secs: 60,
            ..TunerOptions::default()
        },
        ..input1
    };
    let TunerOutcome::Completed(rep2) =
        run_autotune(&input2, &runner2, |_| {}).expect("resumed run")
    else {
        panic!("expected resumed completion");
    };
    assert!(
        !seen_params
            .lock()
            .expect("seen_params lock")
            .contains(&winner_params),
        "winner candidate from previous run should not be re-benchmarked on resume"
    );
    assert_eq!(
        rep2.chosen_config.threads,
        Some(winner_t),
        "resumed report must retain the Step 1 winner"
    );
    assert!(
        (rep2.chosen_tg_tps - 15.0).abs() < 1e-6,
        "expected winning tg=15.0 to survive resume, got {}",
        rep2.chosen_tg_tps
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn run_autotune_with_io_lock_never_holds_lock_during_bench_and_avoids_reintroducing_cleared_cache()
{
    let dir = std::env::temp_dir().join(format!("speedia_tuner_io_lock_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create dir");
    let cache_path = dir.join("bench_cache.json");
    let cp_path = dir.join("tuner_checkpoint.json");

    let hw = sample_hw(PowerState::Ac, None);
    let model = sample_model();
    let mut stale_model = sample_model();
    stale_model.path = "stale_other_model.gguf".to_owned();
    let stale_key = BenchCacheKey::build_full(
        &stale_model,
        Some("b13091"),
        &["CPU".to_owned()],
        &hw,
        false,
        Some(OptimizationGoal::Fast),
        None,
    );
    let stale_cfg = EngineConfig::new(&stale_model.path);
    let stale_meas = BenchMeasurement {
        pp_tokens_per_sec: 100.0,
        tg_tokens_per_sec: 10.0,
        pp_samples: vec![100.0],
        tg_samples: vec![10.0],
        repetitions: 1,
        n_prompt: 128,
        n_gen: 64,
        warmup_discarded: false,
        elapsed_ms: 5,
        throttling_detected: false,
        build_number: Some(13091),
        build_commit: None,
        backends: Some("CPU".to_owned()),
    };
    let stale_report = TunerReport {
        schema: TUNER_REPORT_SCHEMA_V2.to_owned(),
        cache_key: stale_key.clone(),
        cache_key_digest: stale_key.digest(),
        from_cache: false,
        completed: true,
        budget_exhausted: false,
        steps_done: None,
        steps_total: None,
        saved_to_cache: false,
        selected_goal: OptimizationGoal::Fast,
        model_name: "stale".to_owned(),
        quantization: "Q4_K_M".to_owned(),
        engine_version: Some("b13091".to_owned()),
        power_state: Some(PowerState::Ac),
        extended_thermal_test: false,
        throttling_detected: false,
        elapsed_ms: 5,
        defaults_config: None,
        defaults_pp_tps: None,
        defaults_tg_tps: None,
        baseline_config: stale_cfg.clone(),
        baseline_pp_tps: 100.0,
        baseline_tg_tps: 10.0,
        chosen_config: stale_cfg.clone(),
        chosen_pp_tps: 100.0,
        chosen_tg_tps: 10.0,
        tg_improvement_percent: 0.0,
        pp_improvement_percent: 0.0,
        tg_delta_vs_defaults_percent: None,
        pp_delta_vs_defaults_percent: None,
        tg_delta_vs_heuristic_percent: 0.0,
        pp_delta_vs_heuristic_percent: 0.0,
        defaults_were_already_best: false,
        heuristic_was_already_best: true,
        profiles: generate_three_profiles(
            &hw,
            &stale_model,
            None,
            Some("b13091"),
            &stale_cfg,
            &stale_meas,
            &[],
        ),
        trials: Vec::new(),
        alternatives: Vec::new(),
        warnings: Vec::new(),
    };
    let mut init_store = BenchCacheStore::new();
    init_store.upsert(stale_key.clone(), stale_report);
    init_store
        .save_to_path(&cache_path)
        .expect("save stale cache");

    struct ClearDuringBenchRunner<'a> {
        caps: BenchCapabilities,
        io_lock: &'a Mutex<()>,
        cache_path: &'a Path,
        cleared: AtomicBool,
    }
    impl BenchRunner for ClearDuringBenchRunner<'_> {
        fn capabilities(&self) -> &BenchCapabilities {
            &self.caps
        }
        fn run_bench(
            &self,
            _params: &BenchRunParams,
            _remaining_budget: Duration,
        ) -> Result<BenchMeasurement, BenchFailureKind> {
            let guard = self
                .io_lock
                .try_lock()
                .expect("bench_io_lock must NOT be held while running llama-bench");
            if !self.cleared.swap(true, Ordering::SeqCst) {
                let mut store = BenchCacheStore::load_or_quarantine(self.cache_path).0;
                store.clear();
                store
                    .save_to_path(self.cache_path)
                    .expect("clear cache mid-bench");
            }
            drop(guard);
            Ok(BenchMeasurement {
                pp_tokens_per_sec: 120.0,
                tg_tokens_per_sec: 15.0,
                pp_samples: vec![120.0],
                tg_samples: vec![15.0],
                repetitions: 1,
                n_prompt: 128,
                n_gen: 64,
                warmup_discarded: false,
                elapsed_ms: 5,
                throttling_detected: false,
                build_number: Some(13091),
                build_commit: None,
                backends: Some("CPU".to_owned()),
            })
        }
        fn is_cancelled(&self) -> bool {
            false
        }
    }

    let io_lock = Mutex::new(());
    let caps = BenchCapabilities::from_help(
        "  -t, --threads N\n",
        Some("b13091".to_owned()),
        vec!["CPU".to_owned()],
    );
    let runner = ClearDuringBenchRunner {
        caps,
        io_lock: &io_lock,
        cache_path: &cache_path,
        cleared: AtomicBool::new(false),
    };
    let input = TunerInput {
        hardware: &hw,
        model: &model,
        supported_server_flags: None,
        engine_version: Some("b13091"),
        binary_path: Path::new("llama-bench.exe"),
        options: TunerOptions {
            time_budget_secs: 30,
            ..TunerOptions::default()
        },
        cache_path: Some(cache_path.clone()),
        checkpoint_path: Some(cp_path),
    };
    let TunerOutcome::Completed(_) =
        run_autotune_with_io_lock(&input, &runner, Some(&io_lock), |_| {})
            .expect("run with io lock")
    else {
        panic!("expected completion");
    };

    let (final_store, warn) = BenchCacheStore::load_or_quarantine(&cache_path);
    assert!(warn.is_none(), "unexpected cache warning: {warn:?}");
    assert!(
        final_store.find(&stale_key).is_none(),
        "stale cache entry cleared mid-run must not be reintroduced"
    );
    assert_eq!(final_store.entries.len(), 1);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn resume_ignores_rejected_trials_when_rebuilding_peak_tg_and_peak_pp() {
    let dir =
        std::env::temp_dir().join(format!("speedia_tuner_peak_resume_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create dir");
    let cp_path = dir.join("tuner_checkpoint.json");

    let hw = sample_hw(PowerState::Ac, None);
    let model = sample_model();
    let caps = BenchCapabilities::from_help(
        "  -t, --threads N\n  -fa, --flash-attn 0|1\n",
        Some("b13091".to_owned()),
        vec!["CPU".to_owned()],
    );
    let opts = TunerOptions {
        resume: true,
        time_budget_secs: 60,
        ..TunerOptions::default()
    };
    let workload = BenchWorkload::for_hardware(&hw, &opts);
    let cache_key = BenchCacheKey::build_full(
        &model,
        Some("b13091"),
        &caps.backends,
        &hw,
        false,
        Some(OptimizationGoal::Fast),
        Some(&workload),
    );

    let mut base_cfg = suggest_config(
        &hw,
        Some(&model),
        OptimizationGoal::Fast,
        None,
        "127.0.0.1",
        8080,
    )
    .config;
    base_cfg.model_path = model.path.clone();

    let make_meas = |tg: f64, pp: f64| BenchMeasurement {
        pp_tokens_per_sec: pp,
        tg_tokens_per_sec: tg,
        pp_samples: vec![pp],
        tg_samples: vec![tg],
        repetitions: 1,
        n_prompt: 128,
        n_gen: 64,
        warmup_discarded: false,
        elapsed_ms: 5,
        throttling_detected: false,
        build_number: Some(13091),
        build_commit: None,
        backends: Some("CPU".to_owned()),
    };

    let base_meas = make_meas(10.0, 100.0);
    let mut rejected_slower_cfg = base_cfg.clone();
    rejected_slower_cfg.threads = Some(2);
    let mut rejected_noise_cfg = base_cfg.clone();
    rejected_noise_cfg.threads = Some(3);

    let cp = TunerCheckpoint {
        schema: TUNER_CHECKPOINT_SCHEMA_V2.to_owned(),
        cache_key,
        model_path: model.path.clone(),
        binary_path: "llama-bench.exe".to_owned(),
        options: opts.clone(),
        created_at_unix_ms: 1,
        updated_at_unix_ms: 2,
        elapsed_ms: 100,
        defaults_attempted: true,
        seed_attempted: false,
        defaults_config: None,
        defaults_measurement: None,
        baseline_config: Some(base_cfg.clone()),
        baseline_measurement: Some(base_meas.clone()),
        current_best_config: Some(base_cfg.clone()),
        current_best_measurement: Some(base_meas.clone()),
        current_step_index: 4,
        completed_trials: vec![
            BenchTrial {
                step: TunerStep::Baseline,
                candidate_label: "Baseline".to_owned(),
                config: base_cfg.clone(),
                measurement: Some(base_meas),
                outcome: TrialOutcome::Baseline,
                tg_delta_percent: Some(0.0),
                pp_delta_percent: Some(0.0),
                note: None,
            },
            BenchTrial {
                step: TunerStep::Threads,
                candidate_label: "Rejected slower spike".to_owned(),
                config: rejected_slower_cfg.clone(),
                measurement: Some(make_meas(5.0, 1_000.0)),
                outcome: TrialOutcome::RejectedSlower,
                tg_delta_percent: Some(-50.0),
                pp_delta_percent: Some(900.0),
                note: None,
            },
            BenchTrial {
                step: TunerStep::Threads,
                candidate_label: "Rejected noise spike".to_owned(),
                config: rejected_noise_cfg.clone(),
                measurement: Some(make_meas(10.1, 1_000.0)),
                outcome: TrialOutcome::RejectedNoise,
                tg_delta_percent: Some(1.0),
                pp_delta_percent: Some(900.0),
                note: None,
            },
        ],
        tested_signatures: vec![
            config_bench_signature(&base_cfg),
            config_bench_signature(&rejected_slower_cfg),
            config_bench_signature(&rejected_noise_cfg),
        ],
        oom_ngl_ceiling: None,
        last_ok_ngl: None,
        step3_batch_done: false,
        warnings: Vec::new(),
    };
    cp.save_to_path(&cp_path).expect("save checkpoint");

    struct FaRunner {
        caps: BenchCapabilities,
        meas: BenchMeasurement,
    }
    impl BenchRunner for FaRunner {
        fn capabilities(&self) -> &BenchCapabilities {
            &self.caps
        }
        fn run_bench(
            &self,
            _params: &BenchRunParams,
            _remaining_budget: Duration,
        ) -> Result<BenchMeasurement, BenchFailureKind> {
            Ok(self.meas.clone())
        }
        fn is_cancelled(&self) -> bool {
            false
        }
    }

    let runner = FaRunner {
        caps,
        // +50% tg with identical pp=100.0: must be Accepted unless peak_pp was inflated to 1000.0.
        meas: make_meas(15.0, 100.0),
    };
    let input = TunerInput {
        hardware: &hw,
        model: &model,
        supported_server_flags: None,
        engine_version: Some("b13091"),
        binary_path: Path::new("llama-bench.exe"),
        options: opts,
        cache_path: None,
        checkpoint_path: Some(cp_path),
    };

    let TunerOutcome::Completed(rep) =
        run_autotune(&input, &runner, |_| {}).expect("resume succeeds")
    else {
        panic!("expected completion");
    };
    let fa_trial = rep
        .trials
        .iter()
        .find(|t| t.step == TunerStep::FlashAttn)
        .expect("FlashAttn trial recorded");
    assert_eq!(
        fa_trial.outcome,
        TrialOutcome::Accepted,
        "FlashAttn (+50% tg, unchanged pp=100) must not be rejected due to RejectedSlower/RejectedNoise pp spike"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn t01_defaults_measured_first_minimal_flags_when_defaults_win_and_v1_cache_invalidated() {
    let dir = std::env::temp_dir().join(format!("speedia_t01_core_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create dir");

    // 1. Legacy v1 bench_cache.json and tuner_checkpoint.json must be invalidated cleanly with notice.
    let legacy_cache = dir.join("bench_cache.json");
    fs::write(
        &legacy_cache,
        r#"{"schema":"speedia.bench_cache.v1","entries":[{"id":"legacy"}]}"#,
    )
    .expect("write legacy v1 cache");
    let (store, warn) = BenchCacheStore::load_or_quarantine(&legacy_cache);
    assert_eq!(store.schema, BENCH_CACHE_SCHEMA_V2);
    assert!(store.entries.is_empty());
    let warn_msg = warn.expect("expected upgrade invalidation warning");
    assert!(
        warn_msg.contains(BENCH_CACHE_SCHEMA_V1) && warn_msg.contains("invalidated 1"),
        "unexpected legacy cache warning: {warn_msg}"
    );

    let legacy_cp = dir.join("tuner_checkpoint.json");
    fs::write(&legacy_cp, r#"{"schema":"speedia.tuner_checkpoint.v1"}"#)
        .expect("write legacy v1 checkpoint");
    let (cp, cp_warn) = TunerCheckpoint::load_or_quarantine(&legacy_cp);
    assert!(cp.is_none());
    assert!(
        cp_warn
            .as_deref()
            .is_some_and(|w| w.contains(TUNER_CHECKPOINT_SCHEMA_V1)),
        "expected legacy checkpoint warning, got: {cp_warn:?}"
    );

    // 2. First candidate must invoke llama-bench with NO tuning flags; when defaults beat
    //    heuristic (and no step beats defaults by >= 3%), defaults win with minimal flags.
    struct DefaultsWinRunner {
        caps: BenchCapabilities,
        calls: RefCell<Vec<BenchRunParams>>,
    }
    impl BenchRunner for DefaultsWinRunner {
        fn capabilities(&self) -> &BenchCapabilities {
            &self.caps
        }
        fn run_bench(
            &self,
            params: &BenchRunParams,
            _rem: Duration,
        ) -> Result<BenchMeasurement, BenchFailureKind> {
            self.calls.borrow_mut().push(params.clone());
            let is_defaults = params.threads.is_none()
                && params.gpu_layers.is_none()
                && params.batch_size.is_none()
                && params.ubatch_size.is_none()
                && params.flash_attn.is_none()
                && params.cache_type_k.is_none()
                && params.cache_type_v.is_none()
                && !params.no_mmap
                && !params.mlock;
            let (tg, pp) = if is_defaults {
                (12.4, 83.5)
            } else {
                (11.2, 80.0)
            };
            Ok(BenchMeasurement {
                pp_tokens_per_sec: pp,
                tg_tokens_per_sec: tg,
                pp_samples: vec![pp],
                tg_samples: vec![tg],
                repetitions: params.repetitions,
                n_prompt: params.n_prompt,
                n_gen: params.n_gen,
                warmup_discarded: true,
                elapsed_ms: 10,
                throttling_detected: false,
                build_number: Some(13091),
                build_commit: None,
                backends: Some("Vulkan".to_owned()),
            })
        }
        fn is_cancelled(&self) -> bool {
            false
        }
    }

    let hw = sample_hw(PowerState::Ac, None);
    let model = sample_model();
    let caps = BenchCapabilities::from_help(
        REAL_BENCH_HELP_B13091,
        Some("b13091".to_owned()),
        vec!["vulkan".to_owned()],
    );
    let runner = DefaultsWinRunner {
        caps,
        calls: RefCell::new(Vec::new()),
    };
    let input = TunerInput {
        hardware: &hw,
        model: &model,
        supported_server_flags: None,
        engine_version: Some("b13091"),
        binary_path: Path::new("llama-bench.exe"),
        options: TunerOptions::default(),
        cache_path: Some(legacy_cache.clone()),
        checkpoint_path: None,
    };
    let TunerOutcome::Completed(report) =
        run_autotune(&input, &runner, |_| {}).expect("defaults win run")
    else {
        panic!("expected completion");
    };

    // First call must have zero tuning flags.
    let first_call = runner.calls.borrow()[0].clone();
    let first_args = build_llama_bench_args(&first_call, Some(&runner.caps), false);
    for forbidden in ["-t", "-ngl", "-b", "-ub", "-fa", "-ctk", "-ctv", "-lm"] {
        assert!(
            !first_args.iter().any(|a| a == forbidden),
            "first defaults call must not pass '{forbidden}': {first_args:?}"
        );
    }

    assert_eq!(report.schema, TUNER_REPORT_SCHEMA_V2);
    assert!(report.defaults_were_already_best);
    assert!(!report.heuristic_was_already_best);
    assert_eq!(report.defaults_tg_tps, Some(12.4));
    assert_eq!(report.baseline_tg_tps, 11.2);
    assert_eq!(report.tg_delta_vs_defaults_percent, Some(0.0));
    assert!(report.tg_delta_vs_heuristic_percent > 10.0);
    assert_eq!(report.tg_improvement_percent, 0.0);
    assert!(
        is_llama_defaults_config(&report.chosen_config),
        "winning Fast profile must use minimal flags when llama.cpp defaults win: {:?}",
        report.chosen_config
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn t02_partial_cache_saved_on_budget_exhaustion_upgraded_on_resume_and_never_overwrites_complete() {
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

    struct BudgetFnRunner<F> {
        caps: BenchCapabilities,
        calls: AtomicUsize,
        handler: F,
    }
    impl<F> BenchRunner for BudgetFnRunner<F>
    where
        F: Fn(&BenchRunParams, usize) -> Result<BenchMeasurement, BenchFailureKind>,
    {
        fn capabilities(&self) -> &BenchCapabilities {
            &self.caps
        }
        fn run_bench(
            &self,
            params: &BenchRunParams,
            _rem: Duration,
        ) -> Result<BenchMeasurement, BenchFailureKind> {
            let n = self.calls.fetch_add(1, AtomicOrdering::Relaxed) + 1;
            (self.handler)(params, n)
        }
        fn is_cancelled(&self) -> bool {
            false
        }
    }

    let dir = std::env::temp_dir().join(format!("speedia_t02_partial_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create dir");
    let cache_path = dir.join("bench_cache.json");
    let cp_path = dir.join("tuner_checkpoint.json");

    let hw = sample_hw(PowerState::Ac, None);
    let model = sample_model();
    let caps = BenchCapabilities::from_help(
        REAL_BENCH_HELP_B13091,
        Some("b13091".to_owned()),
        vec!["cpu".to_owned()],
    );
    let make_meas = |tg: f64, pp: f64| BenchMeasurement {
        pp_tokens_per_sec: pp,
        tg_tokens_per_sec: tg,
        pp_samples: vec![pp],
        tg_samples: vec![tg],
        repetitions: 1,
        n_prompt: 128,
        n_gen: 64,
        warmup_discarded: true,
        elapsed_ms: 5,
        throttling_detected: false,
        build_number: Some(13091),
        build_commit: None,
        backends: Some("CPU".to_owned()),
    };

    // 1. Run that exhausts budget mid-way -> saves complete=false to bench_cache.json + keeps checkpoint.
    let runner_partial = BudgetFnRunner {
        caps: caps.clone(),
        calls: AtomicUsize::new(0),
        handler: |p: &BenchRunParams, call: usize| {
            if call <= 3 {
                let tg = if p.threads == Some(3) { 25.0 } else { 20.0 };
                Ok(make_meas(tg, 120.0))
            } else {
                std::thread::sleep(Duration::from_millis(5_050));
                Err(BenchFailureKind::Timeout)
            }
        },
    };
    let input_partial = TunerInput {
        hardware: &hw,
        model: &model,
        supported_server_flags: None,
        engine_version: Some("b13091"),
        binary_path: Path::new("llama-bench.exe"),
        options: TunerOptions {
            time_budget_secs: 5,
            ..TunerOptions::default()
        },
        cache_path: Some(cache_path.clone()),
        checkpoint_path: Some(cp_path.clone()),
    };
    let TunerOutcome::Completed(rep_partial) =
        run_autotune(&input_partial, &runner_partial, |_| {}).expect("partial run")
    else {
        panic!("expected partial completion");
    };
    assert!(rep_partial.budget_exhausted);
    assert!(!rep_partial.completed);
    assert!(rep_partial.saved_to_cache);
    assert!(cp_path.is_file(), "checkpoint must remain for --resume");

    let (store1, warn1) = BenchCacheStore::load_or_quarantine(&cache_path);
    assert!(warn1.is_none(), "unexpected cache warning: {warn1:?}");
    assert_eq!(store1.entries.len(), 1);
    let partial_entry = &store1.entries[0];
    assert!(!partial_entry.complete);
    assert_eq!(partial_entry.steps_done, Some(3));
    assert!(partial_entry.steps_total.unwrap_or(0) >= 3);

    // Verify serde backward compatibility: omitting `complete` defaults to `true`.
    let mut entry_json = serde_json::to_value(partial_entry).expect("serialize entry");
    entry_json
        .as_object_mut()
        .expect("entry object")
        .remove("complete");
    let parsed_default: BenchCacheEntry =
        serde_json::from_value(entry_json).expect("deserialize entry without complete");
    assert!(parsed_default.complete);

    // 2. Resume completes the run -> replaces partial entry with complete=true and removes checkpoint.
    let runner_complete = BudgetFnRunner {
        caps: caps.clone(),
        calls: AtomicUsize::new(0),
        handler: |p: &BenchRunParams, _: usize| {
            let tg = if p.threads == Some(5) { 30.0 } else { 20.0 };
            Ok(make_meas(tg, 140.0))
        },
    };
    let input_resume = TunerInput {
        options: TunerOptions {
            resume: true,
            time_budget_secs: 60,
            ..TunerOptions::default()
        },
        ..input_partial.clone()
    };
    let TunerOutcome::Completed(rep_complete) =
        run_autotune(&input_resume, &runner_complete, |_| {}).expect("resume complete")
    else {
        panic!("expected full completion");
    };
    assert!(rep_complete.completed);
    assert!(!rep_complete.budget_exhausted);
    assert!(rep_complete.saved_to_cache);
    assert!(!cp_path.exists());

    let (store2, _) = BenchCacheStore::load_or_quarantine(&cache_path);
    assert_eq!(store2.entries.len(), 1);
    assert!(store2.entries[0].complete);
    let complete_tg = store2.entries[0].report.chosen_tg_tps;

    // 3. Subsequent partial run (force_rerun + exhausted budget) must NEVER overwrite complete entry.
    let runner_partial2 = BudgetFnRunner {
        caps,
        calls: AtomicUsize::new(0),
        handler: |_: &BenchRunParams, call: usize| {
            if call <= 2 {
                Ok(make_meas(10.0, 90.0))
            } else {
                std::thread::sleep(Duration::from_millis(5_050));
                Err(BenchFailureKind::Timeout)
            }
        },
    };
    let input_partial2 = TunerInput {
        options: TunerOptions {
            force_rerun: true,
            time_budget_secs: 5,
            ..TunerOptions::default()
        },
        ..input_partial
    };
    let TunerOutcome::Completed(rep_partial2) =
        run_autotune(&input_partial2, &runner_partial2, |_| {}).expect("second partial run")
    else {
        panic!("expected second partial completion");
    };
    assert!(rep_partial2.budget_exhausted);
    assert!(
        !rep_partial2.saved_to_cache,
        "partial run must not overwrite existing complete cache entry"
    );
    let (store3, _) = BenchCacheStore::load_or_quarantine(&cache_path);
    assert_eq!(store3.entries.len(), 1);
    assert!(store3.entries[0].complete);
    assert_eq!(store3.entries[0].report.chosen_tg_tps, complete_tg);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn t03_adaptive_budget_pre_estimation_warning_and_early_stop_pruning() {
    // 1. Adaptive budget formula: clamp(ceil(est * 1.2), 600, 1800)
    assert_eq!(compute_adaptive_budget_secs(100), 600);
    assert_eq!(compute_adaptive_budget_secs(500), 600);
    assert_eq!(compute_adaptive_budget_secs(700), 840);
    assert_eq!(compute_adaptive_budget_secs(1_400), 1_680);
    assert_eq!(compute_adaptive_budget_secs(2_000), 1_800);

    struct SimulatedSlowRunner {
        caps: BenchCapabilities,
        simulated_trial_ms: u64,
        calls: RefCell<Vec<BenchRunParams>>,
    }

    impl BenchRunner for SimulatedSlowRunner {
        fn capabilities(&self) -> &BenchCapabilities {
            &self.caps
        }

        fn run_bench(
            &self,
            params: &BenchRunParams,
            _remaining_budget: Duration,
        ) -> Result<BenchMeasurement, BenchFailureKind> {
            self.calls.borrow_mut().push(params.clone());
            // Constant performance across all candidates so early-stopping triggers
            // after MAX_CONSECUTIVE_NON_IMPROVING (2) trials per multi-candidate step.
            Ok(BenchMeasurement {
                pp_tokens_per_sec: 120.0,
                tg_tokens_per_sec: 20.0,
                pp_samples: vec![120.0, 120.0, 120.0],
                tg_samples: vec![20.0, 20.0, 20.0],
                repetitions: 3,
                n_prompt: params.n_prompt,
                n_gen: params.n_gen,
                warmup_discarded: true,
                elapsed_ms: self.simulated_trial_ms,
                throttling_detected: false,
                build_number: Some(13091),
                build_commit: None,
                backends: Some("Vulkan".to_owned()),
            })
        }

        fn is_cancelled(&self) -> bool {
            false
        }
    }

    let hw = sample_hw(PowerState::Ac, Some(8));
    let model = sample_model();
    let caps = BenchCapabilities::from_help(
        REAL_BENCH_HELP_B13091,
        Some("b13091".to_owned()),
        vec!["vulkan".to_owned()],
    );

    // 2. Default (non-explicit) budget adapts upward from 600s when 50s/trial exceeds 600s.
    let runner_adapt = SimulatedSlowRunner {
        caps: caps.clone(),
        simulated_trial_ms: 50_000,
        calls: RefCell::new(Vec::new()),
    };
    let mut adapt_events = Vec::new();
    let input_adapt = TunerInput {
        hardware: &hw,
        model: &model,
        supported_server_flags: None,
        engine_version: Some("b13091"),
        binary_path: Path::new("llama-bench.exe"),
        options: TunerOptions::default(),
        cache_path: None,
        checkpoint_path: None,
    };
    let TunerOutcome::Completed(rep_adapt) =
        run_autotune(&input_adapt, &runner_adapt, |ev| adapt_events.push(ev))
            .expect("adaptive run")
    else {
        panic!("expected completion");
    };
    assert!(
        adapt_events
            .iter()
            .any(|ev| ev.budget_secs > DEFAULT_TIME_BUDGET_SECS
                && ev.budget_secs <= ADAPTIVE_BUDGET_MAX_SECS),
        "default budget must adapt within 600..=1800 when estimated duration > 600s"
    );
    assert!(
        adapt_events.iter().any(|ev| ev
            .notice
            .as_deref()
            .is_some_and(|n| n.contains("adapted default time budget"))),
        "pre-estimation must emit an adaptive budget notice on progress"
    );
    assert!(
        rep_adapt
            .warnings
            .iter()
            .any(|w| w.contains("adapted default time budget")),
        "adaptive budget adjustment should be recorded in report warnings"
    );

    // Early-stopping must prune batch/ubatch/gpu steps after 2 consecutive non-improving trials.
    let batch_trials = rep_adapt
        .trials
        .iter()
        .filter(|t| t.step == TunerStep::BatchSize)
        .count();
    assert_eq!(
        batch_trials, 2,
        "BatchSize step should early-stop after 2 consecutive non-improving trials, ran {batch_trials}"
    );
    let ubatch_trials = rep_adapt
        .trials
        .iter()
        .filter(|t| t.step == TunerStep::UbatchSize)
        .count();
    assert_eq!(
        ubatch_trials, 2,
        "UbatchSize step should early-stop after 2 consecutive non-improving trials, ran {ubatch_trials}"
    );
    let thread_trials = rep_adapt
        .trials
        .iter()
        .filter(|t| t.step == TunerStep::Threads)
        .count();
    assert!(
        thread_trials <= 2,
        "Threads step with <= 3 focused candidates and early-stop should run <= 2 trials, ran {thread_trials}"
    );

    // 3. Explicit user budget (600s) is ALWAYS respected (never expanded) and warns with --budget-secs.
    let runner_explicit = SimulatedSlowRunner {
        caps,
        simulated_trial_ms: 50_000,
        calls: RefCell::new(Vec::new()),
    };
    let mut explicit_events = Vec::new();
    let input_explicit = TunerInput {
        options: TunerOptions {
            time_budget_secs: DEFAULT_TIME_BUDGET_SECS,
            time_budget_explicit: true,
            ..TunerOptions::default()
        },
        ..input_adapt
    };
    let TunerOutcome::Completed(rep_explicit) =
        run_autotune(&input_explicit, &runner_explicit, |ev| {
            explicit_events.push(ev)
        })
        .expect("explicit budget run")
    else {
        panic!("expected completion");
    };
    assert!(
        explicit_events
            .iter()
            .all(|ev| ev.budget_secs == DEFAULT_TIME_BUDGET_SECS),
        "explicit user time budget must never be overridden by adaptive expansion"
    );
    assert!(
        explicit_events.iter().any(|ev| ev
            .notice
            .as_deref()
            .is_some_and(|n| n.contains("--budget-secs"))),
        "must emit pre-estimation warning suggesting --budget-secs when estimate > explicit budget"
    );
    assert!(
        rep_explicit
            .warnings
            .iter()
            .any(|w| w.contains("--budget-secs")),
        "report warnings must retain --budget-secs suggestion"
    );
}

#[test]
fn t04_derived_profiles_distinguish_measured_vs_estimated_and_never_copy_raw_fast() {
    let hw = sample_hw(PowerState::Ac, None);
    let model = sample_model();

    let make_meas = |tg: f64, pp: f64| BenchMeasurement {
        pp_tokens_per_sec: pp,
        tg_tokens_per_sec: tg,
        pp_samples: vec![pp, pp, pp],
        tg_samples: vec![tg, tg, tg],
        repetitions: 3,
        n_prompt: 512,
        n_gen: 128,
        warmup_discarded: true,
        elapsed_ms: 100,
        throttling_detected: false,
        build_number: Some(13091),
        build_commit: None,
        backends: Some("Vulkan".to_owned()),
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
    fast_cfg.flash_attn = Some(FlashAttnMode::On);
    fast_cfg.cache_type_k = Some(KvCacheType::F16);
    fast_cfg.cache_type_v = Some(KvCacheType::F16);
    let fast_meas = make_meas(20.4, 126.5);

    // Case 1: Lightweight was NOT directly measured (only t=3 with b=2048, ub=512 ran;
    // plus a noisy t=5 trial with +0.5% pp that must not flip LongContext).
    let mut t3_large_batch = fast_cfg.clone();
    t3_large_batch.threads = Some(3);
    let mut t5_noisy = fast_cfg.clone();
    t5_noisy.threads = Some(5);
    let trials_unmeasured = vec![
        BenchTrial {
            step: TunerStep::Baseline,
            candidate_label: "Baseline".to_owned(),
            config: fast_cfg.clone(),
            measurement: Some(fast_meas.clone()),
            outcome: TrialOutcome::Baseline,
            tg_delta_percent: Some(0.0),
            pp_delta_percent: Some(0.0),
            note: None,
        },
        BenchTrial {
            step: TunerStep::Threads,
            candidate_label: "Threads: -t 3".to_owned(),
            config: t3_large_batch,
            measurement: Some(make_meas(20.4, 126.4)),
            outcome: TrialOutcome::RejectedNoise,
            tg_delta_percent: Some(0.0),
            pp_delta_percent: Some(-0.1),
            note: None,
        },
        BenchTrial {
            step: TunerStep::Threads,
            candidate_label: "Threads: -t 5".to_owned(),
            config: t5_noisy,
            measurement: Some(make_meas(20.3, 127.1)), // +0.47% pp (< 3% noise)
            outcome: TrialOutcome::RejectedNoise,
            tg_delta_percent: Some(-0.5),
            pp_delta_percent: Some(0.5),
            note: None,
        },
    ];

    let profiles_unmeasured = generate_three_profiles(
        &hw,
        &model,
        None,
        Some("13091"),
        &fast_cfg,
        &fast_meas,
        &trials_unmeasured,
    );
    let fast_p = profiles_unmeasured
        .iter()
        .find(|p| p.profile.goal == OptimizationGoal::Fast)
        .expect("fast");
    let lc_p = profiles_unmeasured
        .iter()
        .find(|p| p.profile.goal == OptimizationGoal::LongContext)
        .expect("long_context");
    let light_p = profiles_unmeasured
        .iter()
        .find(|p| p.profile.goal == OptimizationGoal::Lightweight)
        .expect("lightweight");

    assert!(!fast_p.estimated_only);
    assert!(!fast_p.profile.bench_result.as_ref().unwrap().is_estimated);

    // LongContext must NOT flip to noisy t=5 (<3% pp gain), and must be marked estimated.
    assert_eq!(lc_p.profile.config.threads, Some(6));
    assert!(lc_p.estimated_only);
    let lc_br = lc_p.profile.bench_result.as_ref().expect("lc bench result");
    assert!(lc_br.is_estimated);
    assert!(
        (lc_br.tg_tokens_per_sec - fast_meas.tg_tokens_per_sec).abs() > 0.1,
        "estimated LongContext (q8_0 KV) must not copy Fast's raw measured speed"
    );

    // Lightweight was NOT measured with b=512, ub=256 -> estimated_only & scaled pp/tg.
    assert!(light_p.estimated_only);
    let light_br = light_p
        .profile
        .bench_result
        .as_ref()
        .expect("light bench result");
    assert!(light_br.is_estimated);
    assert!(
        light_br.pp_tokens_per_sec < 120.0,
        "unmeasured Lightweight (b=512, ub=256) must estimate lower pp instead of copying 126.4, got {}",
        light_br.pp_tokens_per_sec
    );

    // Case 2: Lightweight WAS directly measured (exact signature match in trials) -> [measured]!
    let exact_light_cfg = light_p.profile.config.clone();
    let exact_light_meas = make_meas(17.2, 98.5);
    let mut trials_measured = trials_unmeasured;
    trials_measured.push(BenchTrial {
        step: TunerStep::UbatchSize,
        candidate_label: "Micro-batch size: -ub 256".to_owned(),
        config: exact_light_cfg,
        measurement: Some(exact_light_meas),
        outcome: TrialOutcome::Accepted,
        tg_delta_percent: Some(0.0),
        pp_delta_percent: Some(0.0),
        note: None,
    });

    let profiles_measured = generate_three_profiles(
        &hw,
        &model,
        None,
        Some("13091"),
        &fast_cfg,
        &fast_meas,
        &trials_measured,
    );
    let light_meas_p = profiles_measured
        .iter()
        .find(|p| p.profile.goal == OptimizationGoal::Lightweight)
        .expect("lightweight measured");
    assert!(
        !light_meas_p.estimated_only,
        "directly measured Lightweight config must have estimated_only = false"
    );
    let light_meas_br = light_meas_p
        .profile
        .bench_result
        .as_ref()
        .expect("measured light bench result");
    assert!(!light_meas_br.is_estimated);
    assert!((light_meas_br.tg_tokens_per_sec - 17.2).abs() < 1e-6);
    assert!((light_meas_br.pp_tokens_per_sec - 98.5).abs() < 1e-6);
}

#[test]
fn t06_progress_reaches_exact_n_of_n_despite_skips_and_early_stop() {
    let hw = sample_hw(PowerState::Ac, Some(8));
    let model = sample_model();
    let caps = BenchCapabilities::from_help(
        REAL_BENCH_HELP_B13091,
        Some("b13091".to_owned()),
        vec!["vulkan".to_owned()],
    );
    let mut runner = MockBenchRunner::new(caps);
    runner.heuristic_best = true;
    let mut events = Vec::new();
    let input = TunerInput {
        hardware: &hw,
        model: &model,
        supported_server_flags: None,
        engine_version: Some("b13091"),
        binary_path: Path::new("llama-bench.exe"),
        options: TunerOptions::default(),
        cache_path: None,
        checkpoint_path: None,
    };
    let TunerOutcome::Completed(report) =
        run_autotune(&input, &runner, |ev| events.push(ev)).expect("run")
    else {
        panic!("expected completion");
    };

    let gen_ev = events
        .iter()
        .find(|ev| ev.phase == TunerStep::GeneratingProfiles)
        .expect("GeneratingProfiles progress event");
    let n = u32::try_from(report.trials.len()).unwrap();
    assert_eq!(gen_ev.completed_trials, n);
    assert_eq!(
        gen_ev.estimated_total_trials, n,
        "GeneratingProfiles progress must finish at exact N/N ({n}/{n}), got {}/{}",
        gen_ev.completed_trials, gen_ev.estimated_total_trials
    );
    assert!((gen_ev.percent - 100.0).abs() < 1e-6);

    let done_ev = events.last().expect("Completed event");
    assert_eq!(done_ev.phase, TunerStep::Completed);
    assert_eq!(done_ev.completed_trials, n);
    assert_eq!(done_ev.estimated_total_trials, n);
    assert_eq!(report.steps_done, Some(n));
    assert_eq!(report.steps_total, Some(n));
}

#[test]
fn t07_no_op_offload_rejects_tg_regression_and_only_runs_when_ngl0_won_on_gpu() {
    let help_with_nopo = format!("{REAL_BENCH_HELP_B13091}  -nopo, --no-op-offload <0|1>\n");
    let caps_supported = BenchCapabilities::from_help(
        &help_with_nopo,
        Some("13091".to_owned()),
        vec!["vulkan".to_owned()],
    );
    assert!(caps_supported.supports_no_op_offload());
    assert!(caps_supported.no_op_offload_numeric);

    let mut cfg_nopo = EngineConfig::new("model.gguf");
    cfg_nopo.gpu_layers = Some(0);
    cfg_nopo.no_op_offload = true;
    let workload = BenchWorkload {
        n_prompt: 512,
        n_gen: 128,
        repetitions: 3,
        extended_for_throttling: false,
    };
    let args = build_llama_bench_args(
        &BenchRunParams::from_config(&cfg_nopo, &workload),
        Some(&caps_supported),
        false,
    );
    assert!(
        args.windows(2).any(|w| w == ["--no-op-offload", "1"]),
        "expected numeric --no-op-offload 1 in llama-bench args: {args:?}"
    );

    let hw = sample_hw(PowerState::Ac, Some(8));
    let model = sample_model();
    let make_meas = |tg: f64, pp: f64| BenchMeasurement {
        pp_tokens_per_sec: pp,
        tg_tokens_per_sec: tg,
        pp_samples: vec![pp],
        tg_samples: vec![tg],
        repetitions: 3,
        n_prompt: 512,
        n_gen: 128,
        warmup_discarded: true,
        elapsed_ms: 10,
        throttling_detected: false,
        build_number: Some(13091),
        build_commit: None,
        backends: Some("Vulkan".to_owned()),
    };

    struct NopoFnRunner<F> {
        caps: BenchCapabilities,
        f: F,
    }
    impl<F> BenchRunner for NopoFnRunner<F>
    where
        F: Fn(&BenchRunParams) -> BenchMeasurement,
    {
        fn capabilities(&self) -> &BenchCapabilities {
            &self.caps
        }
        fn run_bench(
            &self,
            params: &BenchRunParams,
            _rem: Duration,
        ) -> Result<BenchMeasurement, BenchFailureKind> {
            Ok((self.f)(params))
        }
        fn is_cancelled(&self) -> bool {
            false
        }
    }

    // 1. -ngl 0 wins, --no-op-offload boosts pp +15% BUT loses tg (-1%) -> MUST BE REJECTED!
    let runner_tg_drop = NopoFnRunner {
        caps: caps_supported.clone(),
        f: |p: &BenchRunParams| {
            if p.gpu_layers == Some(0) && p.no_op_offload {
                make_meas(13.3, 95.0) // pp +18% but tg drops from 13.5 to 13.3
            } else if p.gpu_layers == Some(0) {
                make_meas(13.5, 80.0)
            } else {
                make_meas(11.0, 82.0)
            }
        },
    };
    let input = TunerInput {
        hardware: &hw,
        model: &model,
        supported_server_flags: None,
        engine_version: Some("13091"),
        binary_path: Path::new("llama-bench.exe"),
        options: TunerOptions::default(),
        cache_path: None,
        checkpoint_path: None,
    };
    let TunerOutcome::Completed(rep_drop) =
        run_autotune(&input, &runner_tg_drop, |_| {}).expect("tg drop run")
    else {
        panic!("expected completion");
    };
    assert_eq!(rep_drop.chosen_config.gpu_layers, Some(0));
    assert!(
        !rep_drop.chosen_config.no_op_offload,
        "must reject --no-op-offload when tg regresses even if pp improves"
    );
    assert!(
        rep_drop.trials.iter().any(|t| t.config.no_op_offload),
        "should have probed --no-op-offload after -ngl 0 won on GPU"
    );

    // 2. -ngl 29 wins (not -ngl 0) -> --no-op-offload must NOT be tested at all!
    let runner_gpu_wins = NopoFnRunner {
        caps: caps_supported,
        f: |p: &BenchRunParams| {
            if p.gpu_layers.unwrap_or(0) >= 28 {
                make_meas(45.0, 220.0)
            } else {
                make_meas(12.0, 80.0)
            }
        },
    };
    let TunerOutcome::Completed(rep_gpu) =
        run_autotune(&input, &runner_gpu_wins, |_| {}).expect("gpu wins run")
    else {
        panic!("expected completion");
    };
    assert!(
        !rep_gpu.trials.iter().any(|t| t.config.no_op_offload),
        "must NOT probe --no-op-offload when -ngl 0 did not win"
    );
}

#[test]
fn e6_01_newer_schema_bench_cache_and_checkpoint_stay_untouched_and_legacy_preserved() {
    let dir = std::env::temp_dir().join(format!("speedia_e6_01_tuner_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create dir");

    // 1. Newer schema (v99) with unknown future fields must stay byte-for-byte intact on load & save.
    let cache_v99_path = dir.join("bench_cache_v99.json");
    let cache_v99_bytes =
        br#"{"schema":"speedia.bench_cache.v99","future_only":{"k":123},"entries":["opaque"]}"#;
    fs::write(&cache_v99_path, cache_v99_bytes).expect("write v99 cache");

    let (loaded, warn) = BenchCacheStore::load_or_quarantine(&cache_v99_path);
    assert!(loaded.entries.is_empty());
    let warn_msg = warn.expect("expected newer schema warning for bench_cache v99");
    assert!(
        warn_msg.contains("newer version") && warn_msg.contains("speedia.bench_cache.v99"),
        "unexpected newer-schema warning: {warn_msg}"
    );
    assert_eq!(
        fs::read(&cache_v99_path).expect("v99 cache must remain on disk"),
        cache_v99_bytes,
        "v99 bench_cache.json must remain byte-for-byte intact after load"
    );
    assert!(
        loaded.save_to_path(&cache_v99_path).is_err(),
        "save_to_path must refuse to overwrite a newer-schema bench_cache.json"
    );
    assert_eq!(
        fs::read(&cache_v99_path).expect("v99 cache must remain after save attempt"),
        cache_v99_bytes,
        "v99 bench_cache.json must remain byte-for-byte intact after save attempt"
    );

    // 2. Older schema (v1) must be preserved as *.v1.bak instead of destroyed on next write.
    let cache_v1_path = dir.join("bench_cache_v1.json");
    let cache_v1_bytes = br#"{"schema":"speedia.bench_cache.v1","entries":[{"id":"old"}]}"#;
    fs::write(&cache_v1_path, cache_v1_bytes).expect("write v1 cache");
    let (v1_loaded, v1_warn) = BenchCacheStore::load_or_quarantine(&cache_v1_path);
    assert!(v1_loaded.entries.is_empty());
    assert!(v1_warn.is_some());
    let v1_bak = dir.join("bench_cache_v1.json.v1.bak");
    assert!(
        v1_bak.is_file(),
        "legacy v1 cache must be backed up to *.v1.bak"
    );
    assert_eq!(fs::read(&v1_bak).expect("read v1 bak"), cache_v1_bytes);

    // 3. Invalid JSON must still be quarantined to *.corrupt.*.bak.
    let cache_bad_path = dir.join("bench_cache_bad.json");
    fs::write(&cache_bad_path, "{ not valid json").expect("write bad cache");
    let (_, bad_warn) = BenchCacheStore::load_or_quarantine(&cache_bad_path);
    assert!(bad_warn.is_some());
    assert!(!cache_bad_path.exists());
    let entries: Vec<String> = fs::read_dir(&dir)
        .expect("read dir")
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        entries
            .iter()
            .any(|n| n.starts_with("bench_cache_bad.json.corrupt.") && n.ends_with(".bak")),
        "corrupt bench_cache must be quarantined: {entries:?}"
    );

    // 4. Newer schema checkpoint (v99) stays untouched on load, save, AND remove_file.
    let cp_v99_path = dir.join("tuner_checkpoint_v99.json");
    let cp_v99_bytes = br#"{"schema":"speedia.tuner_checkpoint.v99","future":true}"#;
    fs::write(&cp_v99_path, cp_v99_bytes).expect("write v99 cp");
    let (cp_loaded, cp_warn) = TunerCheckpoint::load_or_quarantine(&cp_v99_path);
    assert!(cp_loaded.is_none());
    let cp_warn_msg = cp_warn.expect("expected newer schema warning for checkpoint v99");
    assert!(
        cp_warn_msg.contains("newer version")
            && cp_warn_msg.contains("speedia.tuner_checkpoint.v99"),
        "unexpected checkpoint newer-schema warning: {cp_warn_msg}"
    );
    assert_eq!(
        fs::read(&cp_v99_path).expect("v99 cp must stay on disk"),
        cp_v99_bytes
    );
    assert!(
        TunerCheckpoint::remove_file(&cp_v99_path).is_err(),
        "remove_file must refuse to delete a newer-schema checkpoint"
    );
    assert_eq!(
        fs::read(&cp_v99_path).expect("v99 cp must remain after remove attempt"),
        cp_v99_bytes
    );

    // 5. Legacy v1 checkpoint preserved as *.v1.bak.
    let cp_v1_path = dir.join("tuner_checkpoint_v1.json");
    let cp_v1_bytes = br#"{"schema":"speedia.tuner_checkpoint.v1"}"#;
    fs::write(&cp_v1_path, cp_v1_bytes).expect("write v1 cp");
    let (cp_v1, cp_v1_warn) = TunerCheckpoint::load_or_quarantine(&cp_v1_path);
    assert!(cp_v1.is_none());
    assert!(cp_v1_warn.is_some());
    let cp_v1_bak = dir.join("tuner_checkpoint_v1.json.v1.bak");
    assert!(
        cp_v1_bak.is_file(),
        "legacy v1 checkpoint must be backed up to *.v1.bak"
    );
    assert_eq!(fs::read(&cp_v1_bak).expect("read cp v1 bak"), cp_v1_bytes);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn trial_timeout_scales_with_workload_and_baseline_timeout_falls_back_to_defaults() {
    let desktop_hw = sample_hw(PowerState::Ac, Some(8));
    let mobile_hw = sample_hw(PowerState::Ac, None);
    let battery_hw = sample_hw(PowerState::Battery, Some(8));

    let std_wl = BenchWorkload::for_hardware(&desktop_hw, &TunerOptions::default());
    assert_eq!(std_wl.trial_timeout_secs(), DEFAULT_TRIAL_TIMEOUT_SECS);

    let mobile_wl = BenchWorkload::for_hardware(&mobile_hw, &TunerOptions::default());
    assert_eq!(mobile_wl.trial_timeout_secs(), 180);

    let ext_wl = BenchWorkload::for_hardware(
        &desktop_hw,
        &TunerOptions {
            extended_thermal_test: true,
            ..TunerOptions::default()
        },
    );
    assert_eq!(ext_wl.trial_timeout_secs(), 240);

    let battery_wl = BenchWorkload::for_hardware(&battery_hw, &TunerOptions::default());
    assert_eq!(battery_wl.trial_timeout_secs(), 240);

    let tiny_wl = BenchWorkload::for_hardware(
        &desktop_hw,
        &TunerOptions {
            n_prompt_override: Some(256),
            n_gen_override: Some(64),
            repetitions_override: Some(1),
            ..TunerOptions::default()
        },
    );
    assert_eq!(tiny_wl.trial_timeout_secs(), DEFAULT_TRIAL_TIMEOUT_SECS);

    let huge_wl = BenchWorkload::for_hardware(
        &desktop_hw,
        &TunerOptions {
            n_prompt_override: Some(2048),
            n_gen_override: Some(512),
            repetitions_override: Some(5),
            ..TunerOptions::default()
        },
    );
    assert_eq!(huge_wl.trial_timeout_secs(), MAX_TRIAL_TIMEOUT_SECS);

    struct BaselineTimeoutRunner {
        caps: BenchCapabilities,
        calls: std::sync::atomic::AtomicUsize,
        max_seen_budget: std::sync::Mutex<Duration>,
        fail_defaults_too: bool,
    }
    impl BenchRunner for BaselineTimeoutRunner {
        fn capabilities(&self) -> &BenchCapabilities {
            &self.caps
        }
        fn run_bench(
            &self,
            _params: &BenchRunParams,
            remaining_budget: Duration,
        ) -> Result<BenchMeasurement, BenchFailureKind> {
            let mut guard = self.max_seen_budget.lock().unwrap();
            if remaining_budget > *guard {
                *guard = remaining_budget;
            }
            drop(guard);

            let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            if self.fail_defaults_too && call <= 2 {
                return Err(BenchFailureKind::Timeout);
            }
            // Call 1 = llama.cpp defaults (succeeds), Call 2 = SpeedIA heuristic baseline (times out).
            if call == 2 {
                return Err(BenchFailureKind::Timeout);
            }
            Ok(BenchMeasurement {
                pp_tokens_per_sec: 120.0,
                tg_tokens_per_sec: 20.0,
                pp_samples: vec![120.0],
                tg_samples: vec![20.0],
                repetitions: 3,
                n_prompt: 1024,
                n_gen: 256,
                warmup_discarded: true,
                elapsed_ms: 5,
                throttling_detected: false,
                build_number: None,
                build_commit: None,
                backends: None,
            })
        }
        fn is_cancelled(&self) -> bool {
            false
        }
    }

    let model = sample_model();
    let runner_fallback = BaselineTimeoutRunner {
        caps: BenchCapabilities::default(),
        calls: std::sync::atomic::AtomicUsize::new(0),
        max_seen_budget: std::sync::Mutex::new(Duration::ZERO),
        fail_defaults_too: false,
    };
    let input = TunerInput {
        hardware: &desktop_hw,
        model: &model,
        supported_server_flags: None,
        engine_version: Some("b13091"),
        binary_path: Path::new("llama-bench.exe"),
        options: TunerOptions {
            time_budget_secs: 900,
            extended_thermal_test: true,
            ..TunerOptions::default()
        },
        cache_path: None,
        checkpoint_path: None,
    };

    let outcome =
        run_autotune(&input, &runner_fallback, |_| {}).expect("falls back to llama.cpp defaults");
    let max_seen = *runner_fallback.max_seen_budget.lock().unwrap();
    assert!(
        max_seen > Duration::from_secs(DEFAULT_TRIAL_TIMEOUT_SECS)
            && max_seen <= Duration::from_secs(240),
        "extended thermal workload must allow up to 240s per trial, saw {max_seen:?}"
    );
    match outcome {
        TunerOutcome::Completed(report) => {
            assert!(
                report.warnings.iter().any(|w| {
                    w.contains("SpeedIA heuristic baseline exceeded the 240s per-trial timeout")
                        && w.contains("continuing from llama.cpp defaults")
                }),
                "expected baseline timeout fallback warning, got: {:?}",
                report.warnings
            );
            assert!(report.defaults_tg_tps.is_some());
        }
        TunerOutcome::Cancelled { .. } => panic!("unexpected cancel"),
    }

    // When BOTH defaults and heuristic baseline time out, autotune returns an explicit limit error.
    let runner_both_fail = BaselineTimeoutRunner {
        caps: BenchCapabilities::default(),
        calls: std::sync::atomic::AtomicUsize::new(0),
        max_seen_budget: std::sync::Mutex::new(Duration::ZERO),
        fail_defaults_too: true,
    };
    let err = run_autotune(&input, &runner_both_fail, |_| {})
        .expect_err("must fail when both defaults and baseline time out");
    let err_msg = err.to_string();
    assert!(
        err_msg.contains("autotuner timed out during baseline benchmark")
            && err_msg.contains("240s per-trial limit"),
        "unexpected baseline timeout error: {err_msg}"
    );
}

struct SeedMockRunner {
    caps: BenchCapabilities,
    cancelled: AtomicBool,
    calls: RefCell<Vec<BenchRunParams>>,
    seed_threads: u32,
    seed_tg: f64,
    seed_pp: f64,
    seed_oom: bool,
    cancel_on_call: Option<usize>,
}

impl SeedMockRunner {
    fn new(caps: BenchCapabilities, seed_threads: u32, seed_tg: f64, seed_pp: f64) -> Self {
        Self {
            caps,
            cancelled: AtomicBool::new(false),
            calls: RefCell::new(Vec::new()),
            seed_threads,
            seed_tg,
            seed_pp,
            seed_oom: false,
            cancel_on_call: None,
        }
    }
}

impl BenchRunner for SeedMockRunner {
    fn capabilities(&self) -> &BenchCapabilities {
        &self.caps
    }

    fn run_bench(
        &self,
        params: &BenchRunParams,
        _remaining_budget: Duration,
    ) -> Result<BenchMeasurement, BenchFailureKind> {
        let call_num = {
            let mut guard = self.calls.borrow_mut();
            guard.push(params.clone());
            guard.len()
        };
        if let Some(limit) = self.cancel_on_call
            && call_num >= limit
        {
            self.cancelled.store(true, Ordering::SeqCst);
            return Err(BenchFailureKind::Cancelled);
        }
        if params.threads == Some(self.seed_threads) && params.gpu_layers == Some(0) {
            if self.seed_oom {
                return Err(BenchFailureKind::OutOfMemory {
                    detail: "vk::OutOfDeviceMemoryError".to_owned(),
                });
            }
            return Ok(BenchMeasurement {
                pp_tokens_per_sec: self.seed_pp,
                tg_tokens_per_sec: self.seed_tg,
                pp_samples: vec![self.seed_pp],
                tg_samples: vec![self.seed_tg],
                repetitions: params.repetitions,
                n_prompt: params.n_prompt,
                n_gen: params.n_gen,
                warmup_discarded: true,
                elapsed_ms: 15,
                throttling_detected: false,
                build_number: Some(13091),
                build_commit: None,
                backends: Some("Vulkan".to_owned()),
            });
        }
        Ok(BenchMeasurement {
            pp_tokens_per_sec: 100.0,
            tg_tokens_per_sec: 20.0,
            pp_samples: vec![100.0],
            tg_samples: vec![20.0],
            repetitions: params.repetitions,
            n_prompt: params.n_prompt,
            n_gen: params.n_gen,
            warmup_discarded: true,
            elapsed_ms: 15,
            throttling_detected: false,
            build_number: Some(13091),
            build_commit: None,
            backends: Some("Vulkan".to_owned()),
        })
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

#[test]
fn community_seed_adopted_when_faster_and_saved_only_after_local_measurement() {
    let dir = std::env::temp_dir().join(format!("speedia_seed_accept_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    let cache_path = dir.join("bench_cache.json");
    let cp_path = dir.join("tuner_checkpoint.json");

    let hw = sample_hw(PowerState::Ac, None);
    let model = sample_model();
    let caps = BenchCapabilities::from_help(
        REAL_BENCH_HELP_B13091,
        Some("b13091".to_owned()),
        vec!["Vulkan".to_owned()],
    );
    let seed = crate::bench_report::ShareableBenchConfig {
        threads: Some(4),
        gpu_layers: Some(0),
        batch_size: Some(512),
        ubatch_size: Some(256),
        ..crate::bench_report::ShareableBenchConfig::default()
    };

    let runner = SeedMockRunner::new(caps, 4, 28.0, 120.0);
    let input = TunerInput {
        hardware: &hw,
        model: &model,
        supported_server_flags: None,
        engine_version: Some("b13091"),
        binary_path: Path::new("llama-bench.exe"),
        options: TunerOptions {
            seed_config: Some(seed),
            seed_label: Some("Ryzen 7530U peer".to_owned()),
            ..TunerOptions::default()
        },
        cache_path: Some(cache_path.clone()),
        checkpoint_path: Some(cp_path),
    };

    let TunerOutcome::Completed(report) =
        run_autotune(&input, &runner, |_| {}).expect("autotune with seed")
    else {
        panic!("expected completion");
    };

    let seed_trial = report
        .trials
        .iter()
        .find(|t| t.step == TunerStep::CommunitySeed)
        .expect("community seed trial recorded");
    assert_eq!(seed_trial.outcome, TrialOutcome::Accepted);
    assert!(seed_trial.candidate_label.contains("Ryzen 7530U peer"));
    assert_eq!(report.chosen_config.threads, Some(4));
    assert!((report.chosen_tg_tps - 28.0).abs() < 0.01);
    assert!(report.saved_to_cache);

    // Only locally measured result is persisted to bench_cache.json.
    let store = BenchCacheStore::load_from_path(&cache_path).expect("load cache");
    assert_eq!(store.entries.len(), 1);
    assert!((store.entries[0].report.chosen_tg_tps - 28.0).abs() < 0.01);
    assert!(!store.entries[0].report.from_cache);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn community_seed_rejected_when_slower_or_within_noise() {
    let hw = sample_hw(PowerState::Ac, None);
    let model = sample_model();
    let caps = BenchCapabilities::from_help(
        REAL_BENCH_HELP_B13091,
        Some("b13091".to_owned()),
        vec!["Vulkan".to_owned()],
    );
    let seed = crate::bench_report::ShareableBenchConfig {
        threads: Some(4),
        gpu_layers: Some(0),
        batch_size: Some(512),
        ubatch_size: Some(256),
        ..crate::bench_report::ShareableBenchConfig::default()
    };

    // Slower seed
    let slower_runner = SeedMockRunner::new(caps.clone(), 4, 15.0, 90.0);
    let input = TunerInput {
        hardware: &hw,
        model: &model,
        supported_server_flags: None,
        engine_version: Some("b13091"),
        binary_path: Path::new("llama-bench.exe"),
        options: TunerOptions {
            seed_config: Some(seed.clone()),
            ..TunerOptions::default()
        },
        cache_path: None,
        checkpoint_path: None,
    };
    let TunerOutcome::Completed(slower_report) =
        run_autotune(&input, &slower_runner, |_| {}).expect("slower seed completes")
    else {
        panic!("expected completion");
    };
    let slower_trial = slower_report
        .trials
        .iter()
        .find(|t| t.step == TunerStep::CommunitySeed)
        .expect("seed trial");
    assert_eq!(slower_trial.outcome, TrialOutcome::RejectedSlower);
    assert!(
        slower_report
            .warnings
            .iter()
            .any(|w| w.contains("slower than local baseline"))
    );

    // Within 3% noise threshold (20.4 vs 20.0 = +2.0%)
    let noise_runner = SeedMockRunner::new(caps, 4, 20.4, 100.0);
    let TunerOutcome::Completed(noise_report) =
        run_autotune(&input, &noise_runner, |_| {}).expect("noise seed completes")
    else {
        panic!("expected completion");
    };
    let noise_trial = noise_report
        .trials
        .iter()
        .find(|t| t.step == TunerStep::CommunitySeed)
        .expect("seed trial");
    assert_eq!(noise_trial.outcome, TrialOutcome::RejectedNoise);
    assert!(
        noise_report
            .warnings
            .iter()
            .any(|w| w.contains("3% noise threshold"))
    );
}

#[test]
fn community_seed_handles_oom_and_duplicate_baseline_gracefully() {
    let hw = sample_hw(PowerState::Ac, None);
    let model = sample_model();
    let caps = BenchCapabilities::from_help(
        REAL_BENCH_HELP_B13091,
        Some("b13091".to_owned()),
        vec!["Vulkan".to_owned()],
    );
    let oom_seed = crate::bench_report::ShareableBenchConfig {
        threads: Some(4),
        gpu_layers: Some(0),
        batch_size: Some(512),
        ubatch_size: Some(256),
        ..crate::bench_report::ShareableBenchConfig::default()
    };
    let mut oom_runner = SeedMockRunner::new(caps.clone(), 4, 30.0, 120.0);
    oom_runner.seed_oom = true;

    let input = TunerInput {
        hardware: &hw,
        model: &model,
        supported_server_flags: None,
        engine_version: Some("b13091"),
        binary_path: Path::new("llama-bench.exe"),
        options: TunerOptions {
            seed_config: Some(oom_seed),
            ..TunerOptions::default()
        },
        cache_path: None,
        checkpoint_path: None,
    };
    let TunerOutcome::Completed(oom_report) =
        run_autotune(&input, &oom_runner, |_| {}).expect("oom seed recovers")
    else {
        panic!("expected completion");
    };
    let oom_trial = oom_report
        .trials
        .iter()
        .find(|t| t.step == TunerStep::CommunitySeed)
        .expect("oom seed trial");
    assert_eq!(oom_trial.outcome, TrialOutcome::OutOfMemory);
    assert!(
        oom_report
            .warnings
            .iter()
            .any(|w| w.contains("ran out of memory"))
    );

    // Duplicate of llama.cpp defaults skips extra benchmark call.
    let dup_runner = SeedMockRunner::new(caps, 4, 30.0, 120.0);
    let dup_input = TunerInput {
        options: TunerOptions {
            seed_config: Some(crate::bench_report::ShareableBenchConfig::default()),
            ..TunerOptions::default()
        },
        ..input
    };
    let TunerOutcome::Completed(dup_report) =
        run_autotune(&dup_input, &dup_runner, |_| {}).expect("duplicate seed skips")
    else {
        panic!("expected completion");
    };
    assert!(
        !dup_report
            .trials
            .iter()
            .any(|t| t.step == TunerStep::CommunitySeed)
    );
    assert!(
        dup_report
            .warnings
            .iter()
            .any(|w| w.contains("already-measured baseline"))
    );
}

#[test]
fn community_seed_bypasses_cache_hit_and_supports_legacy_checkpoint_and_resume() {
    let dir = std::env::temp_dir().join(format!("speedia_seed_cache_cp_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    let cache_path = dir.join("bench_cache.json");
    let cp_path = dir.join("tuner_checkpoint.json");

    let hw = sample_hw(PowerState::Ac, None);
    let model = sample_model();
    let caps = BenchCapabilities::from_help(
        REAL_BENCH_HELP_B13091,
        Some("b13091".to_owned()),
        vec!["Vulkan".to_owned()],
    );

    // Seed cache with a baseline run first.
    let base_runner = SeedMockRunner::new(caps.clone(), 4, 20.0, 100.0);
    let base_input = TunerInput {
        hardware: &hw,
        model: &model,
        supported_server_flags: None,
        engine_version: Some("b13091"),
        binary_path: Path::new("llama-bench.exe"),
        options: TunerOptions::default(),
        cache_path: Some(cache_path.clone()),
        checkpoint_path: Some(cp_path.clone()),
    };
    let _ = run_autotune(&base_input, &base_runner, |_| {}).expect("populate cache");
    assert!(cache_path.is_file());

    // Now run with a seed config: must bypass cache hit and test the seed locally.
    let seed = crate::bench_report::ShareableBenchConfig {
        threads: Some(4),
        gpu_layers: Some(0),
        batch_size: Some(512),
        ubatch_size: Some(256),
        ..crate::bench_report::ShareableBenchConfig::default()
    };
    let seed_runner = SeedMockRunner::new(caps.clone(), 4, 31.0, 130.0);
    let seed_input = TunerInput {
        options: TunerOptions {
            seed_config: Some(seed.clone()),
            ..TunerOptions::default()
        },
        ..base_input
    };
    let TunerOutcome::Completed(seed_report) =
        run_autotune(&seed_input, &seed_runner, |_| {}).expect("seed bypasses cache")
    else {
        panic!("expected completion");
    };
    assert!(!seed_report.from_cache);
    assert!((seed_report.chosen_tg_tps - 31.0).abs() < 0.01);

    // Legacy checkpoint JSON without seed_attempted / seed_config / seed_label deserializes cleanly.
    let mut legacy_json: serde_json::Value = serde_json::to_value(TunerCheckpoint {
        schema: TUNER_CHECKPOINT_SCHEMA_V2.to_owned(),
        cache_key: seed_report.cache_key.clone(),
        model_path: model.path.clone(),
        binary_path: "llama-bench.exe".to_owned(),
        options: TunerOptions::default(),
        created_at_unix_ms: 1,
        updated_at_unix_ms: 2,
        elapsed_ms: 50,
        defaults_attempted: false,
        seed_attempted: false,
        defaults_config: None,
        defaults_measurement: None,
        baseline_config: None,
        baseline_measurement: None,
        current_best_config: None,
        current_best_measurement: None,
        current_step_index: 0,
        completed_trials: Vec::new(),
        tested_signatures: Vec::new(),
        oom_ngl_ceiling: None,
        last_ok_ngl: None,
        step3_batch_done: false,
        warnings: Vec::new(),
    })
    .expect("serialize cp");
    legacy_json
        .as_object_mut()
        .expect("cp obj")
        .remove("seed_attempted");
    let decoded: TunerCheckpoint =
        serde_json::from_value(legacy_json).expect("legacy checkpoint deserializes");
    assert!(!decoded.seed_attempted);
    assert_eq!(decoded.options.seed_config, None);

    // Cancel after CommunitySeed runs, then resume: CommunitySeed must NOT run twice.
    let mut cancel_runner = SeedMockRunner::new(caps.clone(), 4, 32.0, 130.0);
    cancel_runner.cancel_on_call = Some(4); // defaults (1), baseline (2), seed (3), cancel on threads (4)
    let cancel_input = TunerInput {
        options: TunerOptions {
            seed_config: Some(seed.clone()),
            force_rerun: true,
            ..TunerOptions::default()
        },
        cache_path: None,
        checkpoint_path: Some(cp_path.clone()),
        ..base_input
    };
    let TunerOutcome::Cancelled { checkpoint } =
        run_autotune(&cancel_input, &cancel_runner, |_| {}).expect("cancel after seed")
    else {
        panic!("expected cancel");
    };
    assert!(checkpoint.seed_attempted);

    let resume_runner = SeedMockRunner::new(caps, 4, 32.0, 130.0);
    let resume_input = TunerInput {
        options: TunerOptions {
            seed_config: Some(seed),
            resume: true,
            ..TunerOptions::default()
        },
        cache_path: None,
        checkpoint_path: Some(cp_path.clone()),
        ..base_input
    };
    let TunerOutcome::Completed(resumed_report) =
        run_autotune(&resume_input, &resume_runner, |_| {}).expect("resume after seed")
    else {
        panic!("expected completion after resume");
    };
    let seed_trials_count = resumed_report
        .trials
        .iter()
        .filter(|t| t.step == TunerStep::CommunitySeed)
        .count();
    assert_eq!(seed_trials_count, 1);

    let _ = fs::remove_dir_all(&dir);
}
