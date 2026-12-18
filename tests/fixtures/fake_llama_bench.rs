// Pure-std fake `llama-bench` fixture for SpeedIA Stage 5 autotuner integration tests.
use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().collect();

    if args.iter().any(|a| a == "--version") {
        println!("version: 13091 (fakebench)");
        println!("built with rustc for SpeedIA Stage 5 tests");
        return;
    }

    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("usage: llama-bench [options]");
        println!("  -h, --help");
        println!("  --version");
        println!("  -r, --repetitions <n>");
        println!("  -o, --output <csv|json|jsonl|md|sql>");
        println!("  --list-devices");
        println!("  --no-warmup");
        println!("  --offline");
        println!("  -m, --model <filename>");
        println!("  -p, --n-prompt <n>");
        println!("  -n, --n-gen <n>");
        println!("  -d, --n-depth <n>");
        println!("  -b, --batch-size <n>");
        println!("  -ub, --ubatch-size <n>");
        println!("  -ctk, --cache-type-k <t>");
        println!("  -ctv, --cache-type-v <t>");
        println!("  -t, --threads <n>");
        println!("  -ngl, --n-gpu-layers <n>");
        println!("  -ncmoe, --n-cpu-moe <n>");
        println!("  -fa, --flash-attn <on|off|auto>");
        println!("  -lm, --load-mode <auto|none|mmap|mlock|mmap+mlock|dio>");
        println!("  -ot, --override-tensor <expr>");
        if std::env::var("SPEEDIA_FAKE_BENCH_HIDE_NO_OP_OFFLOAD")
            .ok()
            .as_deref()
            != Some("1")
        {
            println!("  -nopo, --no-op-offload <0|1>");
        }
        return;
    }

    if args.iter().any(|a| a == "--list-devices") {
        if std::env::var("SPEEDIA_FAKE_BENCH_NO_GPU").ok().as_deref() == Some("1") {
            println!("Available devices:");
        } else {
            println!("Available devices:");
            println!("  Vulkan0: Mock Vulkan GPU (8192 MiB, 8192 MiB free)");
        }
        return;
    }

    let mut threads: u32 = 6;
    let mut ngl: u32 = 0;
    let mut batch: u32 = 2048;
    let mut ubatch: u32 = 512;
    let mut flash_attn = "auto".to_owned();
    let mut ctk = "f16".to_owned();
    let mut n_prompt: u32 = 512;
    let mut n_gen: u32 = 128;
    let mut reps: usize = 3;
    let mut ngl_set = false;
    let mut no_op_offload = false;
    let mut any_tuning_flag = false;

    let mut idx = 1;
    while idx < args.len() {
        match args[idx].as_str() {
            "-t" | "--threads" if idx + 1 < args.len() => {
                threads = args[idx + 1].parse().unwrap_or(threads);
                any_tuning_flag = true;
                idx += 2;
            }
            "-ngl" | "--n-gpu-layers" if idx + 1 < args.len() => {
                ngl = args[idx + 1].parse().unwrap_or(ngl);
                ngl_set = true;
                any_tuning_flag = true;
                idx += 2;
            }
            "-b" | "--batch-size" if idx + 1 < args.len() => {
                batch = args[idx + 1].parse().unwrap_or(batch);
                any_tuning_flag = true;
                idx += 2;
            }
            "-ub" | "--ubatch-size" if idx + 1 < args.len() => {
                ubatch = args[idx + 1].parse().unwrap_or(ubatch);
                any_tuning_flag = true;
                idx += 2;
            }
            "-fa" | "--flash-attn" if idx + 1 < args.len() => {
                flash_attn = args[idx + 1].clone();
                any_tuning_flag = true;
                idx += 2;
            }
            "-ctk" | "--cache-type-k" if idx + 1 < args.len() => {
                ctk = args[idx + 1].clone();
                any_tuning_flag = true;
                idx += 2;
            }
            "-ctv" | "--cache-type-v" if idx + 1 < args.len() => {
                any_tuning_flag = true;
                idx += 2;
            }
            "-lm" | "--load-mode" | "-ncmoe" | "--n-cpu-moe" | "-ot" | "--override-tensor"
                if idx + 1 < args.len() =>
            {
                any_tuning_flag = true;
                idx += 2;
            }
            "-nopo" | "--no-op-offload" => {
                any_tuning_flag = true;
                if idx + 1 < args.len() && (args[idx + 1] == "0" || args[idx + 1] == "1") {
                    no_op_offload = args[idx + 1] == "1";
                    idx += 2;
                } else {
                    no_op_offload = true;
                    idx += 1;
                }
            }
            "--no-mmap" | "--mlock" | "--cpu-moe" | "-cmoe" => {
                any_tuning_flag = true;
                idx += 1;
            }
            "-p" | "--n-prompt" if idx + 1 < args.len() => {
                n_prompt = args[idx + 1].parse().unwrap_or(n_prompt);
                idx += 2;
            }
            "-n" | "--n-gen" if idx + 1 < args.len() => {
                n_gen = args[idx + 1].parse().unwrap_or(n_gen);
                idx += 2;
            }
            "-r" | "--repetitions" if idx + 1 < args.len() => {
                reps = args[idx + 1].parse().unwrap_or(reps).max(1);
                idx += 2;
            }
            _ => idx += 1,
        }
    }

    if let Ok(delay_str) = std::env::var("SPEEDIA_FAKE_BENCH_DELAY_MS") {
        if let Ok(ms) = delay_str.parse::<u64>() {
            if ms > 0 {
                std::thread::sleep(Duration::from_millis(ms));
            }
        }
    }

    if let Ok(oom_str) = std::env::var("SPEEDIA_FAKE_BENCH_OOM_NGL") {
        if let Ok(oom_ngl) = oom_str.parse::<u32>() {
            if ngl >= oom_ngl {
                eprintln!(
                    "ggml_vulkan: vk::OutOfDeviceMemoryError: failed to allocate device memory for {ngl} layers"
                );
                std::process::exit(1);
            }
        }
    }

    eprintln!("load_backend: loaded Vulkan backend (fake)");
    if let Ok(extra_err) = std::env::var("SPEEDIA_FAKE_BENCH_STDERR_LINE") {
        if !extra_err.is_empty() {
            eprintln!("{extra_err}");
        }
    }

    let defaults_best =
        std::env::var("SPEEDIA_FAKE_BENCH_DEFAULTS_BEST").ok().as_deref() == Some("1");
    let defaults_beat_heuristic = std::env::var("SPEEDIA_FAKE_BENCH_DEFAULTS_BEAT_HEURISTIC")
        .ok()
        .as_deref()
        == Some("1");
    let no_op_offload_helps = std::env::var("SPEEDIA_FAKE_BENCH_NO_OP_OFFLOAD_HELPS")
        .ok()
        .as_deref()
        == Some("1");
    let heuristic_best =
        std::env::var("SPEEDIA_FAKE_BENCH_HEURISTIC_BEST").ok().as_deref() == Some("1");
    let throttle = std::env::var("SPEEDIA_FAKE_BENCH_THROTTLE").ok().as_deref() == Some("1");

    let (tg_base, pp_base) = if defaults_best {
        // Pure llama.cpp defaults (no tuning flags) beat every tuned candidate.
        if !any_tuning_flag {
            (52.0, 240.0)
        } else {
            (44.0, 210.0)
        }
    } else if defaults_beat_heuristic {
        // Simulates E1 (20B): defaults (12.4/83.5) beat heuristic (11.2/80.0),
        // while -ngl 0 (13.5/78.0) improves tg by +8.9% vs defaults (+20.5% vs heuristic)
        // with slightly lower prompt speed (-6.6% vs defaults, -2.5% vs heuristic).
        // When SPEEDIA_FAKE_BENCH_NO_OP_OFFLOAD_HELPS=1, --no-op-offload with -ngl 0
        // recovers prompt speed to 86.0 (+10.3%) without losing generation speed (13.6).
        if !any_tuning_flag {
            (12.4, 83.5)
        } else if ngl_set && ngl == 0 && no_op_offload && no_op_offload_helps {
            (13.6, 86.0)
        } else if ngl_set && ngl == 0 {
            (13.5, 78.0)
        } else {
            (11.2, 80.0)
        }
    } else if heuristic_best {
        // Baseline (6 physical cores, max ngl, b=2048, ub=512, fa=on, kv=f16) wins.
        let t_score = if threads == 6 { 42.0 } else { 37.0 };
        let g_score = if ngl >= 28 { 14.0 } else { 4.0 };
        let b_score = if batch >= 1024 && ubatch == 512 {
            210.0
        } else {
            175.0
        };
        let fa_score = if flash_attn == "on" { 4.0 } else { 0.0 };
        (t_score + g_score + fa_score, b_score)
    } else {
        // Make fewer threads (e.g., 4/5) + -b 512 + -ub 256 + -fa off outperform baseline.
        let t_score = match threads {
            3 | 4 | 5 => 45.0,
            6 => 36.0,
            _ => 32.0,
        };
        let g_score = (ngl.min(28) as f64) * 0.65;
        let fa_score = if flash_attn == "off" { 4.5 } else { 0.0 };
        let kv_score = if ctk == "q8_0" { 3.2 } else { 0.0 };
        let pp_b = match (batch, ubatch) {
            (512, 256) => 260.0,
            (512, _) => 235.0,
            (1024, _) => 210.0,
            _ => 185.0,
        };
        (
            t_score + g_score + fa_score + kv_score,
            pp_b + (ngl.min(28) as f64) * 1.5,
        )
    };

    let mut pp_samples = Vec::with_capacity(reps);
    let mut tg_samples = Vec::with_capacity(reps);
    for i in 0..reps {
        let jitter = match i % 3 {
            0 => 0.995,
            1 => 1.0,
            _ => 1.005,
        };
        pp_samples.push(pp_base * jitter);
        let tg_factor = if throttle {
            1.15 - (i as f64) * 0.14
        } else {
            jitter
        };
        tg_samples.push(tg_base * tg_factor);
    }

    let pp_avg: f64 = pp_samples.iter().sum::<f64>() / (pp_samples.len() as f64);
    let tg_avg: f64 = tg_samples.iter().sum::<f64>() / (tg_samples.len() as f64);

    let pp_list = pp_samples
        .iter()
        .map(|v| format!("{v:.4}"))
        .collect::<Vec<_>>()
        .join(", ");
    let tg_list = tg_samples
        .iter()
        .map(|v| format!("{v:.4}"))
        .collect::<Vec<_>>()
        .join(", ");

    println!(
        r#"[
  {{
    "build_commit": "fakebench",
    "build_number": 13091,
    "backends": "Vulkan",
    "n_threads": {threads},
    "n_gpu_layers": {ngl},
    "n_batch": {batch},
    "n_ubatch": {ubatch},
    "n_prompt": {n_prompt},
    "n_gen": 0,
    "avg_ts": {pp_avg:.4},
    "samples_ts": [ {pp_list} ]
  }},
  {{
    "build_commit": "fakebench",
    "build_number": 13091,
    "backends": "Vulkan",
    "n_threads": {threads},
    "n_gpu_layers": {ngl},
    "n_batch": {batch},
    "n_ubatch": {ubatch},
    "n_prompt": 0,
    "n_gen": {n_gen},
    "avg_ts": {tg_avg:.4},
    "samples_ts": [ {tg_list} ]
  }}
]"#
    );
}
