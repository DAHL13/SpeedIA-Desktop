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

#[test]
fn start_ollama_strips_inherited_ollama_env_except_validated_ollama_models() {
    use std::sync::Mutex;
    static ENV_LOCK: Mutex<()> = Mutex::new(());
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    let root = std::env::temp_dir().join(format!(
        "speedia_ollama_env_strip_test_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root);
    paths.ensure_dirs().expect("ensure dirs");
    let models_dir = root.join("ollama_models");
    std::fs::create_dir_all(&models_dir).expect("create models dir");

    let fake_bin = compile_fake_ollama(&root.join("bin"));
    let platform = Arc::new(MockPlatform::windows_with_high_performance());
    platform.set_auto_register_pids(true);
    let sys_guard = Arc::new(SystemGuard::new(
        paths.restore_journal_path(),
        platform,
        true,
    ));
    let manager = EngineManager::with_system_guard(paths, sys_guard);

    struct EnvRestore {
        origins: Option<std::ffi::OsString>,
        debug: Option<std::ffi::OsString>,
        models: Option<std::ffi::OsString>,
    }
    impl Drop for EnvRestore {
        fn drop(&mut self) {
            unsafe {
                match &self.origins {
                    Some(v) => std::env::set_var("OLLAMA_ORIGINS", v),
                    None => std::env::remove_var("OLLAMA_ORIGINS"),
                }
                match &self.debug {
                    Some(v) => std::env::set_var("OLLAMA_DEBUG", v),
                    None => std::env::remove_var("OLLAMA_DEBUG"),
                }
                match &self.models {
                    Some(v) => std::env::set_var("OLLAMA_MODELS", v),
                    None => std::env::remove_var("OLLAMA_MODELS"),
                }
            }
        }
    }
    let _restore = EnvRestore {
        origins: std::env::var_os("OLLAMA_ORIGINS"),
        debug: std::env::var_os("OLLAMA_DEBUG"),
        models: std::env::var_os("OLLAMA_MODELS"),
    };

    // Case 1: valid local OLLAMA_MODELS is preserved & visible; OLLAMA_ORIGINS/DEBUG are stripped.
    // SAFETY: Serialized by `ENV_LOCK` within this test binary.
    unsafe {
        std::env::set_var("OLLAMA_ORIGINS", "*");
        std::env::set_var("OLLAMA_DEBUG", "1");
        std::env::set_var("OLLAMA_MODELS", &models_dir);
    }
    let port1 = free_loopback_port();
    let cfg1 = EngineConfig {
        host: "127.0.0.1".to_owned(),
        port: port1,
        ..EngineConfig::default()
    };
    let snap1 = manager
        .start_ollama(&fake_bin, cfg1, None, LifecycleOptions::default())
        .expect("start_ollama with inherited env");
    wait_for_running(&manager, Duration::from_secs(10));
    let expected_models = models_dir.to_string_lossy().into_owned();
    assert!(
        snap1
            .env_vars
            .contains(&("OLLAMA_MODELS".to_owned(), expected_models.clone()))
    );
    assert!(
        snap1
            .command_line
            .as_deref()
            .is_some_and(|cl| cl.contains("OLLAMA_MODELS="))
    );
    let logs1 = manager.logs_since(None, 200);
    let text1: String = logs1
        .lines
        .iter()
        .map(|l| l.line.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        text1.contains("FAKE_OLLAMA_ENV OLLAMA_ORIGINS=http://127.0.0.1"),
        "inherited OLLAMA_ORIGINS must be replaced with strict http://127.0.0.1 (SPD-01):\n{text1}"
    );
    assert!(
        !text1.contains("FAKE_OLLAMA_ENV OLLAMA_ORIGINS=*"),
        "inherited wildcard OLLAMA_ORIGINS must not leak:\n{text1}"
    );
    assert!(
        !text1.contains("FAKE_OLLAMA_ENV OLLAMA_DEBUG="),
        "OLLAMA_DEBUG must be stripped:\n{text1}"
    );
    assert!(
        text1.contains(&format!("FAKE_OLLAMA_ENV OLLAMA_MODELS={expected_models}")),
        "valid OLLAMA_MODELS must be forwarded:\n{text1}"
    );
    manager.stop().expect("stop case 1");

    // Case 2: UNC OLLAMA_MODELS must be dropped completely.
    // SAFETY: Serialized by `ENV_LOCK` within this test binary.
    unsafe {
        std::env::set_var("OLLAMA_MODELS", r"\\evil-server\share\models");
    }
    let port2 = free_loopback_port();
    let cfg2 = EngineConfig {
        host: "127.0.0.1".to_owned(),
        port: port2,
        ..EngineConfig::default()
    };
    let snap2 = manager
        .start_ollama(&fake_bin, cfg2, None, LifecycleOptions::default())
        .expect("start_ollama with UNC OLLAMA_MODELS");
    wait_for_running(&manager, Duration::from_secs(10));
    assert!(
        !snap2.env_vars.iter().any(|(k, _)| k == "OLLAMA_MODELS"),
        "UNC OLLAMA_MODELS must not appear in snapshot.env_vars"
    );
    let logs2 = manager.logs_since(Some(logs1.next_seq), 200);
    let text2: String = logs2
        .lines
        .iter()
        .map(|l| l.line.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !text2.contains("FAKE_OLLAMA_ENV OLLAMA_MODELS="),
        "UNC OLLAMA_MODELS must be stripped:\n{text2}"
    );
    manager.stop().expect("stop case 2");

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn failed_ollama_preload_clears_active_model_and_sets_visible_note_code() {
    let root = std::env::temp_dir().join(format!(
        "speedia_ollama_preload_fail_test_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root);
    paths.ensure_dirs().expect("ensure dirs");

    let fake_bin = compile_fake_ollama(&root.join("bin"));
    let platform = Arc::new(MockPlatform::windows_with_high_performance());
    platform.set_auto_register_pids(true);
    let sys_guard = Arc::new(SystemGuard::new(
        paths.restore_journal_path(),
        platform,
        true,
    ));
    let manager = EngineManager::with_system_guard(paths, sys_guard);
    let port = free_loopback_port();
    let cfg = EngineConfig {
        host: "127.0.0.1".to_owned(),
        port,
        ..EngineConfig::default()
    };

    manager
        .start_ollama(
            &fake_bin,
            cfg,
            Some("missing-model:latest".to_owned()),
            LifecycleOptions::default(),
        )
        .expect("start_ollama");
    wait_for_running(&manager, Duration::from_secs(10));

    let snap = manager.snapshot();
    assert!(
        snap.active_model.is_none(),
        "failed preload must clear active_model, got {:?}",
        snap.active_model
    );
    assert!(
        matches!(
            snap.last_note_code,
            Some(speedia_engine::EngineNoteCode::OllamaPreloadFailed { ref model })
                if model == "missing-model:latest"
        ),
        "expected OllamaPreloadFailed note code, got {:?}",
        snap.last_note_code
    );

    manager.stop().expect("stop ollama");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn router_bridge_emits_ollama_session_without_api_key_and_removes_on_stop() {
    use speedia_engine::{ENGINE_SESSION_SCHEMA_V1, EngineSessionBridgeFile};

    let root = std::env::temp_dir().join(format!(
        "speedia_ollama_router_bridge_test_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root);
    paths.ensure_dirs().expect("ensure dirs");
    let session_path = paths.engine_session_path();

    let fake_bin = compile_fake_ollama(&root.join("bin"));
    let platform = Arc::new(MockPlatform::windows_with_high_performance());
    platform.set_auto_register_pids(true);
    let sys_guard = Arc::new(SystemGuard::new(
        paths.restore_journal_path(),
        platform,
        true,
    ));
    let manager = EngineManager::with_system_guard(paths, sys_guard);
    let port = free_loopback_port();
    let cfg = EngineConfig {
        host: "127.0.0.1".to_owned(),
        port,
        ..EngineConfig::default()
    };

    let opts = LifecycleOptions {
        allow_local_router_bridge: true,
        ..LifecycleOptions::default()
    };
    let start_snap = manager
        .start_ollama(&fake_bin, cfg, Some("qwen2.5:3b".to_owned()), opts)
        .expect("start_ollama with bridge");
    assert!(start_snap.router_bridge_active);
    assert!(session_path.is_file());

    let raw = std::fs::read_to_string(&session_path).expect("read session file");
    assert!(
        !raw.contains("api_key"),
        "ollama engine_session.json must omit api_key: {raw}"
    );
    let session: EngineSessionBridgeFile =
        serde_json::from_str(&raw).expect("parse ollama session");
    assert_eq!(session.schema, ENGINE_SESSION_SCHEMA_V1);
    assert_eq!(session.engine_kind, EngineKind::Ollama);
    assert_eq!(session.host, "127.0.0.1");
    assert_eq!(session.port, port);
    assert!(session.pid > 0);
    assert!(session.api_key.is_none());
    assert!(session.started_at_unix_ms > 0);

    wait_for_running(&manager, Duration::from_secs(10));
    manager.stop().expect("stop ollama");
    assert!(!session_path.exists());

    let _ = std::fs::remove_dir_all(&root);
}
