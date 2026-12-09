//! Integration tests for `EngineManager` lifecycle using `tests/fixtures/fake_llama_server.rs`.

use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use speedia_core::engine_config::EngineConfig;
use speedia_engine::download::{
    EngineBackend, INSTALLED_ENGINES_SCHEMA_V1, InstalledEngineEntry, InstalledEngineManifest,
    save_installed_manifest,
};
use speedia_engine::manager::{
    AutoRestartConfig, EngineManager, HealthCheckResult, LifecycleOptions, check_llama_health,
};
use speedia_engine::paths::SpeediaPaths;
use speedia_engine::traits::EngineStatus;
use speedia_engine::{EngineError, probe_llama_server};

static FAKE_SERVER_BIN: OnceLock<PathBuf> = OnceLock::new();

fn fake_server_binary() -> &'static PathBuf {
    FAKE_SERVER_BIN.get_or_init(|| {
        let out_dir = std::env::temp_dir().join(format!("speedia_fake_srv_{}", std::process::id()));
        std::fs::create_dir_all(&out_dir).expect("create fake server dir");
        let exe_name = if cfg!(target_os = "windows") {
            "llama-server.exe"
        } else {
            "llama-server"
        };
        let exe_path = out_dir.join(exe_name);
        let src_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("tests")
            .join("fixtures")
            .join("fake_llama_server.rs");
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
        let status = Command::new(rustc)
            .arg(&src_path)
            .arg("-o")
            .arg(&exe_path)
            .status()
            .expect("compile fake_llama_server.rs");
        assert!(status.success(), "rustc failed on fake_llama_server.rs");
        exe_path
    })
}

fn free_loopback_port() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind ephemeral port");
    listener.local_addr().expect("local_addr").port()
}

fn temp_paths(tag: &str) -> (PathBuf, SpeediaPaths) {
    let root = std::env::temp_dir().join(format!("speedia_eng_it_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = SpeediaPaths::from_base_dir(&root);
    paths.ensure_dirs().expect("ensure dirs");
    (root, paths)
}

fn wait_until<F: FnMut() -> bool>(timeout: Duration, mut pred: F) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

#[test]
fn probes_starts_checks_health_switches_model_and_stops_cleanly() {
    let bin = fake_server_binary();
    let probe = probe_llama_server(bin).expect("probe fake server");
    assert_eq!(probe.version.as_deref(), Some("13090 (fakebeef)"));
    assert!(probe.supported_flags.supports("--host"));
    assert!(probe.supported_flags.supports("--port"));
    assert!(probe.backends.iter().any(|b| b == "vulkan"));

    let (root, paths) = temp_paths("lifecycle");
    let manager = EngineManager::new(paths);

    let port1 = free_loopback_port();
    let mut cfg1 = EngineConfig::new("model_a.gguf");
    cfg1.port = port1;
    cfg1.cpu_moe = true; // Fake server omits --cpu-moe, verifying flag adaptation warning.
    cfg1.extra_args = vec!["--simulate-loading".to_owned()];

    let snap = manager
        .start(bin, cfg1, LifecycleOptions::default())
        .expect("start model A");
    assert!(!snap.omitted_flags.is_empty());

    assert!(
        wait_until(Duration::from_secs(5), || {
            matches!(manager.snapshot().status, EngineStatus::Running { .. })
        }),
        "engine did not reach Running state: {:?}",
        manager.snapshot().status
    );

    assert_eq!(
        check_llama_health("127.0.0.1", port1, Duration::from_secs(1)),
        HealthCheckResult::Ready
    );

    let logs = manager.logs_since(None, 200);
    assert!(logs.lines.iter().any(|l| l.line.contains("model_a.gguf")));
    assert!(logs.log_file_path.is_file());

    // Starting a second model must cleanly stop the first (single active model).
    let port2 = free_loopback_port();
    let mut cfg2 = EngineConfig::new("model_b.gguf");
    cfg2.port = port2;
    manager
        .start(bin, cfg2, LifecycleOptions::default())
        .expect("switch to model B");

    assert!(
        wait_until(Duration::from_secs(5), || {
            matches!(manager.snapshot().status, EngineStatus::Running { .. })
        }),
        "model B did not reach Running state"
    );
    assert!(
        !matches!(
            check_llama_health("127.0.0.1", port1, Duration::from_millis(300)),
            HealthCheckResult::Ready
        ),
        "model A port should no longer be healthy after switching"
    );

    let stopped = manager.stop().expect("stop manager");
    assert_eq!(stopped.status, EngineStatus::Stopped);
    assert!(
        !matches!(
            check_llama_health("127.0.0.1", port2, Duration::from_millis(300)),
            HealthCheckResult::Ready
        ),
        "model B port should be closed after stop"
    );

    drop(manager);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn unloads_model_after_idle_timeout() {
    let bin = fake_server_binary();
    let (root, paths) = temp_paths("idle");
    let manager = EngineManager::new(paths);

    let port = free_loopback_port();
    let mut cfg = EngineConfig::new("idle_model.gguf");
    cfg.port = port;

    let options = LifecycleOptions {
        idle_timeout_secs: Some(1),
        auto_restart: AutoRestartConfig::default(),
        startup_timeout_secs: 10,
    };

    manager.start(bin, cfg, options).expect("start");
    assert!(wait_until(Duration::from_secs(5), || {
        matches!(manager.snapshot().status, EngineStatus::Running { .. })
    }));

    assert!(
        wait_until(Duration::from_secs(5), || {
            let s = manager.snapshot();
            s.status == EngineStatus::Stopped
                && s.last_note.as_deref() == Some("Unloaded due to inactivity")
        }),
        "engine did not unload after idle timeout: {:?}",
        manager.snapshot()
    );

    drop(manager);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn auto_restarts_up_to_limit_then_marks_failed() {
    let bin = fake_server_binary();
    let (root, paths) = temp_paths("restart");
    let manager = EngineManager::new(paths);

    let port = free_loopback_port();
    let mut cfg = EngineConfig::new("crashing_model.gguf");
    cfg.port = port;
    cfg.extra_args = vec!["--crash-after-ms".to_owned(), "250".to_owned()];

    let options = LifecycleOptions {
        idle_timeout_secs: None,
        auto_restart: AutoRestartConfig {
            enabled: true,
            max_attempts: 2,
            backoff_ms: 100,
        },
        startup_timeout_secs: 10,
    };

    manager.start(bin, cfg, options).expect("start crashing");

    assert!(
        wait_until(Duration::from_secs(8), || {
            matches!(manager.snapshot().status, EngineStatus::Failed { .. })
        }),
        "engine did not reach Failed after exhausting restarts: {:?}",
        manager.snapshot()
    );
    assert_eq!(manager.snapshot().restart_attempts, 2);

    drop(manager);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn blocks_starting_unaccepted_managed_binary() {
    let bin = fake_server_binary();
    let (root, paths) = temp_paths("unaccepted");

    let copied_bin = paths
        .engines_dir
        .join(bin.file_name().expect("fake bin name"));
    std::fs::copy(bin, &copied_bin).expect("copy fake server");

    let manifest = InstalledEngineManifest {
        schema: INSTALLED_ENGINES_SCHEMA_V1.to_owned(),
        entries: vec![InstalledEngineEntry {
            id: "managed:unaccepted".to_owned(),
            tag: "b13090".to_owned(),
            backend: EngineBackend::Cpu,
            backend_detail: "cpu".to_owned(),
            asset_name: "fake.zip".to_owned(),
            install_dir: paths.engines_dir.clone(),
            binary_path: copied_bin.clone(),
            sha256: "0".repeat(64),
            size_bytes: 10,
            accepted_by_user: false,
            installed_at_unix: 1,
        }],
    };
    save_installed_manifest(&paths, &manifest).expect("save manifest");

    let manager = EngineManager::new(paths);
    let mut cfg = EngineConfig::new("model.gguf");
    cfg.port = free_loopback_port();

    let err = manager
        .start(&copied_bin, cfg, LifecycleOptions::default())
        .expect_err("must reject unaccepted binary");
    assert!(matches!(err, EngineError::NotAccepted { .. }));

    let _ = std::fs::remove_dir_all(&root);
}
