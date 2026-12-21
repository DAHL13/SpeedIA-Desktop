//! Integration tests for `OllamaEngine` (`Engine` trait) and `EngineManager::start_ollama`
//! using the hermetic compiled `tests/fixtures/fake_ollama.rs` binary.

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use speedia_core::engine_config::{EngineConfig, FlashAttnMode};
use speedia_core::planner::KvCacheType;
use speedia_engine::{
    Engine, EngineKind, EngineLaunchRequest, EngineManager, EngineStatus, LifecycleOptions,
    OllamaEngine, SpeediaPaths, fetch_ollama_models, fetch_ollama_running_models, ollama_exe_name,
    probe_ollama_binary,
};
use speedia_platform::{MockPlatform, SystemGuard};

fn compile_fake_ollama(dest_dir: &Path) -> PathBuf {
    std::fs::create_dir_all(dest_dir).expect("create fake ollama dir");
    let exe_path = dest_dir.join(ollama_exe_name());
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("tests")
        .join("fixtures")
        .join("fake_ollama.rs");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
    let status = Command::new(rustc)
        .arg(&src)
        .arg("-o")
        .arg(&exe_path)
        .status()
        .expect("run rustc on fake_ollama.rs");
    assert!(status.success(), "rustc failed compiling fake_ollama.rs");
    exe_path
}

fn free_loopback_port() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind ephemeral port");
    listener.local_addr().expect("local addr").port()
}

fn wait_for_running(manager: &EngineManager, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if matches!(manager.snapshot().status, EngineStatus::Running { .. }) {
            return;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    panic!(
        "timed out waiting for Ollama engine to become Running; snapshot={:?}",
        manager.snapshot()
    );
}

#[test]
fn ollama_engine_implements_object_safe_engine_trait_and_manages_lifecycle() {
    let root =
        std::env::temp_dir().join(format!("speedia_ollama_trait_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root);
    paths.ensure_dirs().expect("ensure dirs");

    let fake_bin = compile_fake_ollama(&root.join("bin"));
    let port = free_loopback_port();

    let mut engine: Box<dyn Engine> = Box::new(OllamaEngine::new(paths, Some(fake_bin.clone())));
    assert_eq!(engine.id(), "ollama");
    assert_eq!(engine.kind(), EngineKind::Ollama);
    assert_eq!(engine.status(), EngineStatus::Stopped);

    let caps = engine.probe().expect("probe fake ollama via Engine trait");
    assert_eq!(caps.version.as_deref(), Some("0.33.2-fake"));
    assert!(caps.supported_flags.iter().any(|f| f == "OLLAMA_HOST"));

    let mut req = EngineLaunchRequest::new("qwen2.5:3b");
    req.port = port;
    let cmd = engine.build_command(&req).expect("build ollama command");
    assert_eq!(cmd.len(), 2);
    assert_eq!(cmd[1], "serve");

    engine
        .start(&req)
        .expect("start OllamaEngine via Engine trait");

    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if matches!(engine.status(), EngineStatus::Running { .. }) {
            break;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    assert!(
        matches!(
            engine.status(),
            EngineStatus::Running { ref endpoint, .. } if endpoint == &format!("http://127.0.0.1:{port}")
        ),
        "unexpected engine status: {:?}",
        engine.status()
    );

    engine.stop().expect("stop OllamaEngine");
    assert_eq!(engine.status(), EngineStatus::Stopped);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn engine_manager_starts_ollama_with_verified_env_vars_preloads_model_and_restarts_cleanly() {
    let root = std::env::temp_dir().join(format!("speedia_ollama_mgr_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root);
    paths.ensure_dirs().expect("ensure dirs");

    let fake_bin = compile_fake_ollama(&root.join("bin"));
    let probed = probe_ollama_binary(&fake_bin).expect("probe fake ollama binary");
    assert_eq!(probed.version.as_deref(), Some("0.33.2-fake"));

    let platform = Arc::new(MockPlatform::windows_with_high_performance());
    platform.set_auto_register_pids(true);
    let guard = Arc::new(SystemGuard::new(
        paths.restore_journal_path(),
        platform.clone(),
        true,
    ));
    let manager = EngineManager::with_system_guard(paths, guard);

    let port = free_loopback_port();
    let cfg = EngineConfig {
        host: "127.0.0.1".to_owned(),
        port,
        ctx_size: Some(8192),
        threads: Some(4),
        flash_attn: Some(FlashAttnMode::On),
        cache_type_k: Some(KvCacheType::Q8_0),
        cache_type_v: Some(KvCacheType::Q8_0),
        ..EngineConfig::default()
    };

    let opts = LifecycleOptions {
        idle_timeout_secs: Some(600),
        ..LifecycleOptions::default()
    };

    let start_snap = manager
        .start_ollama(&fake_bin, cfg, Some("qwen2.5:3b".to_owned()), opts)
        .expect("start_ollama succeeds");
    assert_eq!(start_snap.engine_kind, EngineKind::Ollama);
    assert!(!start_snap.metrics_enabled);
    assert!(
        start_snap
            .env_vars
            .contains(&("OLLAMA_HOST".to_owned(), format!("127.0.0.1:{port}")))
    );
    assert!(
        start_snap
            .env_vars
            .contains(&("OLLAMA_CONTEXT_LENGTH".to_owned(), "8192".to_owned()))
    );
    assert!(
        start_snap
            .env_vars
            .contains(&("OLLAMA_FLASH_ATTENTION".to_owned(), "1".to_owned()))
    );
    assert!(
        start_snap
            .env_vars
            .contains(&("OLLAMA_KV_CACHE_TYPE".to_owned(), "q8_0".to_owned()))
    );
    assert!(
        start_snap
            .env_vars
            .contains(&("OLLAMA_KEEP_ALIVE".to_owned(), "600s".to_owned()))
    );
    assert!(
        start_snap
            .env_vars
            .contains(&("OLLAMA_NO_CLOUD".to_owned(), "1".to_owned()))
    );

    wait_for_running(&manager, Duration::from_secs(10));

    // Verify the live loopback Ollama HTTP API endpoints respond cleanly.
    let models =
        fetch_ollama_models("127.0.0.1", port, Duration::from_secs(3)).expect("fetch /api/tags");
    assert!(models.iter().any(|m| m.name == "qwen2.5:3b"));

    let running = fetch_ollama_running_models("127.0.0.1", port, Duration::from_secs(3))
        .expect("fetch /api/ps");
    assert_eq!(running.len(), 1);
    assert_eq!(running[0].name, "qwen2.5:3b");
    assert_eq!(running[0].context_length, Some(8192));

    // Verify child process stdout logged the exact OLLAMA_* env vars passed by SpeedIA.
    let logs = manager.logs_since(None, 200);
    let combined: String = logs
        .lines
        .iter()
        .map(|l| l.line.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        combined.contains(&format!("FAKE_OLLAMA_ENV OLLAMA_HOST=127.0.0.1:{port}")),
        "expected OLLAMA_HOST in logs:\n{combined}"
    );
    assert!(
        combined.contains("FAKE_OLLAMA_ENV OLLAMA_CONTEXT_LENGTH=8192"),
        "expected OLLAMA_CONTEXT_LENGTH in logs:\n{combined}"
    );
    assert!(
        combined.contains("FAKE_OLLAMA_ENV OLLAMA_FLASH_ATTENTION=1"),
        "expected OLLAMA_FLASH_ATTENTION in logs:\n{combined}"
    );
    assert!(
        combined.contains("FAKE_OLLAMA_ENV OLLAMA_KV_CACHE_TYPE=q8_0"),
        "expected OLLAMA_KV_CACHE_TYPE in logs:\n{combined}"
    );
    assert!(
        combined.contains("FAKE_OLLAMA_LOADED qwen2.5:3b ctx=8192"),
        "expected model preload in logs:\n{combined}"
    );

    // Restart must preserve Ollama mode and env vars cleanly.
    manager.restart().expect("restart ollama");
    wait_for_running(&manager, Duration::from_secs(10));
    assert_eq!(manager.snapshot().engine_kind, EngineKind::Ollama);

    // Stop unloads the model and stops the process cleanly.
    let stop_snap = manager.stop().expect("stop ollama");
    assert_eq!(stop_snap.status, EngineStatus::Stopped);

    let final_logs = manager.logs_since(None, 300);
    let all_text: String = final_logs
        .lines
        .iter()
        .map(|l| l.line.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        all_text.contains("FAKE_OLLAMA_UNLOADED qwen2.5:3b"),
        "expected clean unload on stop:\n{all_text}"
    );

    let _ = std::fs::remove_dir_all(&root);
}
