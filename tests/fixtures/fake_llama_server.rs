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
    let simulate_loading =
        std::env::var("SPEEDIA_FAKE_SRV_SIMULATE_LOADING").ok().as_deref() == Some("1");
    let simulate_mlock_fail =
        std::env::var("SPEEDIA_FAKE_SRV_SIMULATE_MLOCK_FAIL").ok().as_deref() == Some("1");
    let disable_slots =
        std::env::var("SPEEDIA_FAKE_SRV_DISABLE_SLOTS").ok().as_deref() == Some("1");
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
        handle_connection(stream, simulate_loading, disable_slots);
    }
}

fn handle_connection(mut stream: TcpStream, simulate_loading: bool, disable_slots: bool) {
    let mut buf = [0_u8; 4096];
    let n = stream.read(&mut buf).unwrap_or(0);
    if n == 0 {
        return;
    }
    let req = String::from_utf8_lossy(&buf[..n]);
    let first_line = req.lines().next().unwrap_or("");

    let (status_line, body) = if first_line.starts_with("GET /health") {
        let count = HEALTH_COUNT.fetch_add(1, Ordering::SeqCst);
        if simulate_loading && count == 0 {
            (
                "503 Service Unavailable",
                r#"{"error":{"message":"Loading model","type":"unavailable_error"}}"#,
            )
        } else {
            ("200 OK", r#"{"status":"ok"}"#)
        }
    } else if first_line.starts_with("GET /slots") {
        if disable_slots {
            ("501 Not Implemented", r#"{"error":{"message":"slots endpoint disabled"}}"#)
        } else {
            ("200 OK", r#"[{"id":0,"is_processing":false}]"#)
        }
    } else if first_line.starts_with("POST /completion") {
        ("200 OK", r#"{"content":"hello from fake llama-server"}"#)
    } else {
        ("404 Not Found", r#"{"error":"not found"}"#)
    };

    let response = format!(
        "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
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
