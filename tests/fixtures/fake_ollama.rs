//! Pure-std fake `ollama` binary fixture for deterministic Stage 8 integration tests.
//!
//! Supports:
//! - `ollama --version` -> prints `ollama version is 0.33.2-fake`
//! - `ollama serve` -> reads `OLLAMA_HOST` and other `OLLAMA_*` env vars, logs them to stdout,
//!   and serves loopback HTTP endpoints:
//!   - `GET /api/version` -> `{"version":"0.33.2-fake"}`
//!   - `GET /api/tags` -> list of fake local models (`qwen2.5:3b`, `llama3.2:latest`)
//!   - `GET /api/ps` -> currently loaded models (updated via `POST /api/generate`)
//!   - `POST /api/generate` -> loads model (or unloads when `"keep_alive":0`)

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--version" || a == "-v") {
        println!("ollama version is 0.33.2-fake");
        return;
    }

    let subcmd = args.get(1).map(String::as_str).unwrap_or("");
    if subcmd != "serve" {
        eprintln!("fake_ollama: unsupported subcommand '{subcmd}'");
        std::process::exit(2);
    }

    let host = std::env::var("OLLAMA_HOST").unwrap_or_else(|_| "127.0.0.1:11434".to_owned());
    let mut env_pairs: Vec<(String, String)> = std::env::vars()
        .filter(|(k, _)| k.starts_with("OLLAMA_"))
        .collect();
    env_pairs.sort_by(|a, b| a.0.cmp(&b.0));
    for (k, v) in &env_pairs {
        println!("FAKE_OLLAMA_ENV {k}={v}");
    }
    let _ = std::io::stdout().flush();

    let listener = match TcpListener::bind(&host) {
        Ok(l) => l,
        Err(err) => {
            eprintln!("fake_ollama: failed to bind {host}: {err}");
            std::process::exit(1);
        }
    };
    println!("FAKE_OLLAMA_LISTENING http://{host}");
    let _ = std::io::stdout().flush();

    let loaded_model: Arc<Mutex<Option<(String, u32)>>> = Arc::new(Mutex::new(None));
    for stream in listener.incoming().flatten() {
        let state = Arc::clone(&loaded_model);
        std::thread::spawn(move || {
            handle_connection(stream, state);
        });
    }
}

fn handle_connection(mut stream: TcpStream, loaded: Arc<Mutex<Option<(String, u32)>>>) {
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
    let mut buf = [0_u8; 8192];
    let n = match stream.read(&mut buf) {
        Ok(n) if n > 0 => n,
        _ => return,
    };
    let req = String::from_utf8_lossy(&buf[..n]);
    let mut lines = req.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");

    let body = req.split("\r\n\r\n").nth(1).unwrap_or("");

    match (method, path) {
        ("GET", "/api/version") => {
            write_json(&mut stream, "200 OK", r#"{"version":"0.33.2-fake"}"#);
        }
        ("GET", "/api/tags") => {
            let tags = r#"{"models":[{"name":"llama3.2:latest","modified_at":"2026-12-20T00:00:00Z","size":2019393189,"details":{"family":"llama","parameter_size":"3.2B","quantization_level":"Q4_K_M"}},{"name":"qwen2.5:3b","modified_at":"2026-12-20T00:00:00Z","size":1929912432,"details":{"family":"qwen2","parameter_size":"3.1B","quantization_level":"Q4_K_M"}}]}"#;
            write_json(&mut stream, "200 OK", tags);
        }
        ("GET", "/api/ps") => {
            let current = loaded.lock().ok().and_then(|g| g.clone());
            let ps_body = match current {
                Some((name, ctx)) => format!(
                    r#"{{"models":[{{"name":"{name}","size":2000000000,"size_vram":1500000000,"context_length":{ctx}}}]}}"#
                ),
                None => r#"{"models":[]}"#.to_owned(),
            };
            write_json(&mut stream, "200 OK", &ps_body);
        }
        ("POST", "/api/generate") => {
            let model = extract_json_string(body, "model").unwrap_or_default();
            let is_unload = body.contains("\"keep_alive\":0") || body.contains("\"keep_alive\": 0");
            if is_unload {
                if let Ok(mut guard) = loaded.lock() {
                    *guard = None;
                }
                println!("FAKE_OLLAMA_UNLOADED {model}");
                let _ = std::io::stdout().flush();
                write_json(
                    &mut stream,
                    "200 OK",
                    r#"{"done":true,"done_reason":"unload"}"#,
                );
            } else if model == "missing-model:latest" {
                println!("FAKE_OLLAMA_LOAD_FAILED {model}");
                let _ = std::io::stdout().flush();
                write_json(
                    &mut stream,
                    "404 Not Found",
                    r#"{"error":"model 'missing-model:latest' not found"}"#,
                );
            } else {
                let ctx = extract_json_u32(body, "num_ctx").unwrap_or(4096);
                if let Ok(mut guard) = loaded.lock() {
                    *guard = Some((model.clone(), ctx));
                }
                println!("FAKE_OLLAMA_LOADED {model} ctx={ctx}");
                let _ = std::io::stdout().flush();
                write_json(
                    &mut stream,
                    "200 OK",
                    r#"{"done":true,"done_reason":"load"}"#,
                );
            }
        }
        _ => {
            write_json(&mut stream, "404 Not Found", r#"{"error":"not found"}"#);
        }
    }
}

fn extract_json_string(body: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let start = body.find(&needle)? + needle.len();
    let rest = body[start..].trim_start().strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].to_owned())
}

fn extract_json_u32(body: &str, key: &str) -> Option<u32> {
    let needle = format!("\"{key}\"");
    let start = body.find(&needle)? + needle.len();
    let rest = body[start..].trim_start().strip_prefix(':')?.trim_start();
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse::<u32>().ok()
}

fn write_json(stream: &mut TcpStream, status: &str, body: &str) {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
}
