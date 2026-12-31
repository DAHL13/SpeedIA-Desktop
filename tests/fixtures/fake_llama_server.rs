// Pure-std fake `llama-server` fixture for SpeedIA Stage 2 lifecycle integration tests.
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

static HEALTH_COUNT: AtomicUsize = AtomicUsize::new(0);

fn main() {
    let args: Vec<String> = std::env::args().collect();

    if args.iter().any(|a| a == "--version") {
        println!("version: 13090 (fakebeef)");
        println!("built with rustc for SpeedIA tests");
        return;
    }

    if args.iter().any(|a| a == "--help" || a == "-h") {
        let hide_metrics =
            std::env::var("SPEEDIA_FAKE_SRV_NO_METRICS").ok().as_deref() == Some("1");
        println!("usage: llama-server [options]");
        println!("  -h,    --help                         show help and exit");
        println!("         --version                      show version");
        println!("  -m,    --model FNAME                  model path");
        println!("         --host HOST                    listen host");
        println!("         --port PORT                    listen port");
        println!("  -t,    --threads N                    number of threads");
        println!("  -ngl,  --n-gpu-layers N               layers in VRAM");
        println!("  -c,    --ctx-size N                   context size");
        println!("  -b,    --batch-size N                 batch size");
        println!("  -ub,   --ubatch-size N                ubatch size");
        println!("  -fa,   --flash-attn [on|off|auto]     Flash Attention mode");
        println!("         --cache-type-k TYPE            KV cache K type");
        println!("         --cache-type-v TYPE            KV cache V type");
        println!("         --no-mmap                      disable mmap");
        println!("         --mlock                        enable mlock");
        println!("         --list-devices                 list devices");
        println!("         --slots                        expose slots monitoring endpoint");
        println!("         --api-key KEY                  API key for authentication");
        if !hide_metrics {
            println!("         --metrics                      enable prometheus compatible metrics endpoint");
        }
        println!("         --fit [on|off]                 fit parameters");
        return;
    }

    if args.iter().any(|a| a == "--list-devices") {
        println!("Available devices:");
        println!("  Vulkan0: Mock GPU (1024 MiB, 1024 MiB free)");
        return;
    }

    let mut host = "127.0.0.1".to_owned();
    let mut port: u16 = 8080;
    let mut model = String::new();
    let mut api_key: Option<String> = None;
    let simulate_loading =
        std::env::var("SPEEDIA_FAKE_SRV_SIMULATE_LOADING").ok().as_deref() == Some("1");
    let simulate_mlock_fail =
        std::env::var("SPEEDIA_FAKE_SRV_SIMULATE_MLOCK_FAIL").ok().as_deref() == Some("1");
    let disable_slots =
        std::env::var("SPEEDIA_FAKE_SRV_DISABLE_SLOTS").ok().as_deref() == Some("1");
    let metrics_enabled = args.iter().any(|a| a == "--metrics");
    let fake_predicted_tps: f64 = std::env::var("SPEEDIA_FAKE_SRV_PREDICTED_TPS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(42.5);
    let fake_prompt_tps: f64 = std::env::var("SPEEDIA_FAKE_SRV_PROMPT_TPS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(185.0);
    let fake_requests_processing: u64 = std::env::var("SPEEDIA_FAKE_SRV_REQUESTS_PROCESSING")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let crash_after_ms: Option<u64> = std::env::var("SPEEDIA_FAKE_SRV_CRASH_AFTER_MS")
        .ok()
        .and_then(|v| v.parse().ok());

    let mut idx = 1;
    while idx < args.len() {
        match args[idx].as_str() {
            "--host" if idx + 1 < args.len() => {
                host = args[idx + 1].clone();
                idx += 2;
            }
            "--port" if idx + 1 < args.len() => {
                port = args[idx + 1].parse().unwrap_or(8080);
                idx += 2;
            }
            "-m" | "--model" if idx + 1 < args.len() => {
                model = args[idx + 1].clone();
                idx += 2;
            }
            "--api-key" if idx + 1 < args.len() => {
                api_key = Some(args[idx + 1].clone());
                idx += 2;
            }
            _ => idx += 1,
        }
    }

    if simulate_mlock_fail && has_mlock_flag(&args) {
        eprintln!("error: failed to mlock model (insufficient working set quota)");
        std::process::exit(1);
    }

    eprintln!("srv load_model: loading model '{model}'");

    if let Some(ms) = crash_after_ms {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(ms));
            eprintln!("fatal: simulated crash after {ms}ms");
            std::process::exit(42);
        });
    }

    let listener = TcpListener::bind((host.as_str(), port)).expect("bind fake llama-server");
    println!("main: HTTP server is listening, hostname = {host}, port = {port}");

    for stream in listener.incoming().flatten() {
        handle_connection(
            stream,
            simulate_loading,
            disable_slots,
            metrics_enabled,
            api_key.as_deref(),
            fake_predicted_tps,
            fake_prompt_tps,
            fake_requests_processing,
        );
    }
}

fn handle_connection(
    mut stream: TcpStream,
    simulate_loading: bool,
    disable_slots: bool,
    metrics_enabled: bool,
    expected_api_key: Option<&str>,
    fake_predicted_tps: f64,
    fake_prompt_tps: f64,
    fake_requests_processing: u64,
) {
    let mut buf = [0_u8; 4096];
    let n = stream.read(&mut buf).unwrap_or(0);
    if n == 0 {
        return;
    }
    let req = String::from_utf8_lossy(&buf[..n]);
    let first_line = req.lines().next().unwrap_or("");
    let auth_ok = match expected_api_key {
        None => true,
        Some(expected) => req.lines().any(|line| {
            let lower = line.to_ascii_lowercase();
            if lower.starts_with("authorization:") {
                if let Some((_, val)) = line.split_once(':') {
                    return val.trim() == format!("Bearer {expected}");
                }
            }
            false
        }),
    };
    let is_health = first_line.starts_with("GET /health");
    if !is_health && !auth_ok {
        let body = r#"{"error":{"message":"Invalid API Key","type":"authentication_error"}}"#;
        let response = format!(
            "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.flush();
        return;
    }

    let (status_line, content_type, body): (&str, &str, String) = if first_line
        .starts_with("GET /health")
    {
        let count = HEALTH_COUNT.fetch_add(1, Ordering::SeqCst);
        if simulate_loading && count == 0 {
            (
                "503 Service Unavailable",
                "application/json",
                r#"{"error":{"message":"Loading model","type":"unavailable_error"}}"#.to_owned(),
            )
        } else {
            ("200 OK", "application/json", r#"{"status":"ok"}"#.to_owned())
        }
    } else if first_line.starts_with("GET /slots") {
        if disable_slots {
            (
                "501 Not Implemented",
                "application/json",
                r#"{"error":{"message":"slots endpoint disabled"}}"#.to_owned(),
            )
        } else {
            (
                "200 OK",
                "application/json",
                r#"[{"id":0,"is_processing":false}]"#.to_owned(),
            )
        }
    } else if first_line.starts_with("GET /metrics") {
        if !metrics_enabled {
            (
                "501 Not Implemented",
                "application/json",
                r#"{"error":{"message":"metrics endpoint disabled"}}"#.to_owned(),
            )
        } else {
            let prom = format!(
                "# HELP llamacpp:prompt_tokens_total Number of prompt tokens processed\n\
# TYPE llamacpp:prompt_tokens_total counter\n\
llamacpp:prompt_tokens_total 64\n\
# HELP llamacpp:prompt_seconds_total Total time spent processing prompts\n\
# TYPE llamacpp:prompt_seconds_total counter\n\
llamacpp:prompt_seconds_total 0.3459\n\
# HELP llamacpp:tokens_predicted_total Number of generation tokens processed\n\
# TYPE llamacpp:tokens_predicted_total counter\n\
llamacpp:tokens_predicted_total 128\n\
# HELP llamacpp:tokens_predicted_seconds_total Total time spent generating tokens\n\
# TYPE llamacpp:tokens_predicted_seconds_total counter\n\
llamacpp:tokens_predicted_seconds_total 3.0117\n\
# HELP llamacpp:prompt_tokens_seconds Average prompt throughput in tokens/s\n\
# TYPE llamacpp:prompt_tokens_seconds gauge\n\
llamacpp:prompt_tokens_seconds {fake_prompt_tps}\n\
# HELP llamacpp:predicted_tokens_seconds Average generation throughput in tokens/s\n\
# TYPE llamacpp:predicted_tokens_seconds gauge\n\
llamacpp:predicted_tokens_seconds {fake_predicted_tps}\n\
# HELP llamacpp:requests_processing Number of requests processing\n\
# TYPE llamacpp:requests_processing gauge\n\
llamacpp:requests_processing {fake_requests_processing}\n\
# HELP llamacpp:requests_deferred Number of requests deferred\n\
# TYPE llamacpp:requests_deferred gauge\n\
llamacpp:requests_deferred 0\n"
            );
            ("200 OK", "text/plain; version=0.0.4", prom)
        }
    } else if first_line.starts_with("POST /completion") {
        (
            "200 OK",
            "application/json",
            r#"{"content":"hello from fake llama-server"}"#.to_owned(),
        )
    } else {
        (
            "404 Not Found",
            "application/json",
            r#"{"error":"not found"}"#.to_owned(),
        )
    };

    let response = format!(
        "HTTP/1.1 {status_line}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

fn has_mlock_flag(args: &[String]) -> bool {
    let mut i = 1;
    while i < args.len() {
        if args[i] == "--mlock" {
            return true;
        }
        if (args[i] == "-lm" || args[i] == "--load-mode")
            && i + 1 < args.len()
            && args[i + 1].contains("mlock")
        {
            return true;
        }
        i += 1;
    }
    false
}
