//! Integration tests for `EngineManager` lifecycle using `tests/fixtures/fake_llama_server.rs`.

use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, Instant};

use speedia_core::engine_config::EngineConfig;
use speedia_core::restore::{
    ProcessPriority, RestoreJournal, SafetyWarningCode, SystemTuningOptions,
};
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
use speedia_platform::{MockPlatform, SystemGuard};

static FAKE_SERVER_BIN: OnceLock<PathBuf> = OnceLock::new();
static ENV_LOCK: RwLock<()> = RwLock::new(());

struct EnvReset(&'static [&'static str]);

impl Drop for EnvReset {
    fn drop(&mut self) {
        for key in self.0 {
            // SAFETY: Tests mutating process env hold `ENV_LOCK.write()` while readers hold `.read()`.
            unsafe { std::env::remove_var(key) };
        }
    }
}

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
    let _env_guard = ENV_LOCK.write().unwrap_or_else(|e| e.into_inner());
    let _reset = EnvReset(&["SPEEDIA_FAKE_SRV_SIMULATE_LOADING"]);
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
    // SAFETY: Protected by `ENV_LOCK.write()`.
    unsafe { std::env::set_var("SPEEDIA_FAKE_SRV_SIMULATE_LOADING", "1") };

    let snap = manager
        .start(bin, cfg1, LifecycleOptions::default())
        .expect("start model A");
    // SAFETY: Protected by `ENV_LOCK.write()`.
    unsafe { std::env::remove_var("SPEEDIA_FAKE_SRV_SIMULATE_LOADING") };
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
    let _env_guard = ENV_LOCK.read().unwrap_or_else(|e| e.into_inner());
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
        ..LifecycleOptions::default()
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
    let _env_guard = ENV_LOCK.write().unwrap_or_else(|e| e.into_inner());
    let _reset = EnvReset(&["SPEEDIA_FAKE_SRV_CRASH_AFTER_MS"]);
    let bin = fake_server_binary();
    let (root, paths) = temp_paths("restart");
    let manager = EngineManager::new(paths);

    let port = free_loopback_port();
    let mut cfg = EngineConfig::new("crashing_model.gguf");
    cfg.port = port;
    // SAFETY: Protected by `ENV_LOCK.write()`.
    unsafe { std::env::set_var("SPEEDIA_FAKE_SRV_CRASH_AFTER_MS", "250") };

    let options = LifecycleOptions {
        idle_timeout_secs: None,
        auto_restart: AutoRestartConfig {
            enabled: true,
            max_attempts: 2,
            backoff_ms: 100,
        },
        startup_timeout_secs: 10,
        ..LifecycleOptions::default()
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
    let _env_guard = ENV_LOCK.read().unwrap_or_else(|e| e.into_inner());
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
            sha256_verified: true,
            companion_asset_name: None,
            companion_sha256: None,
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

#[test]
fn engine_start_and_stop_switches_and_restores_power_plan_and_priority() {
    let _env_guard = ENV_LOCK.read().unwrap_or_else(|e| e.into_inner());
    let bin = fake_server_binary();
    let (root, paths) = temp_paths("safety_normal");
    let platform = Arc::new(MockPlatform::windows_with_high_performance());
    platform.set_auto_register_pids(true);
    let guard = Arc::new(SystemGuard::new(
        paths.restore_journal_path(),
        platform.clone(),
        false,
    ));
    let manager = EngineManager::with_system_guard(paths.clone(), guard);

    let mut cfg = EngineConfig::new("model.gguf");
    cfg.port = free_loopback_port();

    let snap = manager
        .start(
            bin,
            cfg,
            LifecycleOptions {
                system_tuning: SystemTuningOptions {
                    switch_power_plan: true,
                    switch_power_plan_on_battery: false,
                    process_priority: ProcessPriority::High,
                    dry_run: false,
                },
                ..LifecycleOptions::default()
            },
        )
        .expect("start engine with safety tuning");

    let pid = snap.pid.expect("running pid");
    assert_eq!(
        platform.active_plan().map(|p| p.id).as_deref(),
        Some("8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c")
    );
    assert_eq!(platform.recorded_priority(pid), Some(ProcessPriority::High));
    assert!(paths.restore_journal_path().is_file());

    assert!(wait_until(Duration::from_secs(5), || {
        matches!(manager.snapshot().status, EngineStatus::Running { .. })
    }));

    manager.stop().expect("stop engine");
    assert_eq!(
        platform.active_plan().map(|p| p.id).as_deref(),
        Some("381b4222-f694-41f0-9685-ff5bb260df2e")
    );
    assert!(!paths.restore_journal_path().exists());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn engine_idle_unload_restores_power_plan_and_clears_journal() {
    let _env_guard = ENV_LOCK.read().unwrap_or_else(|e| e.into_inner());
    let bin = fake_server_binary();
    let (root, paths) = temp_paths("safety_idle");
    let platform = Arc::new(MockPlatform::windows_with_high_performance());
    platform.set_auto_register_pids(true);
    let guard = Arc::new(SystemGuard::new(
        paths.restore_journal_path(),
        platform.clone(),
        false,
    ));
    let manager = EngineManager::with_system_guard(paths.clone(), guard);

    let mut cfg = EngineConfig::new("idle_safety.gguf");
    cfg.port = free_loopback_port();
    let options = LifecycleOptions {
        idle_timeout_secs: Some(1),
        ..LifecycleOptions::default()
    };

    manager.start(bin, cfg, options).expect("start");
    assert_eq!(
        platform.active_plan().map(|p| p.id).as_deref(),
        Some("8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c")
    );

    assert!(wait_until(Duration::from_secs(6), || {
        manager.snapshot().status == EngineStatus::Stopped
    }));
    assert_eq!(
        platform.active_plan().map(|p| p.id).as_deref(),
        Some("381b4222-f694-41f0-9685-ff5bb260df2e")
    );
    assert!(!paths.restore_journal_path().exists());

    drop(manager);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn engine_auto_restart_updates_journal_pid_and_reapplies_priority() {
    let _env_guard = ENV_LOCK.write().unwrap_or_else(|e| e.into_inner());
    let _reset = EnvReset(&["SPEEDIA_FAKE_SRV_CRASH_AFTER_MS"]);
    let bin = fake_server_binary();
    let (root, paths) = temp_paths("safety_restart");
    let platform = Arc::new(MockPlatform::windows_with_high_performance());
    platform.set_auto_register_pids(true);
    let guard = Arc::new(SystemGuard::new(
        paths.restore_journal_path(),
        platform.clone(),
        false,
    ));
    let manager = EngineManager::with_system_guard(paths.clone(), guard);

    // Observe the respawn snapshot synchronously from the supervisor thread right after
    // `SystemGuard::update_engine_process` updates `restore.json` and reapplies priority,
    // before the respawned fake server can exit and trigger final cleanup.
    #[derive(Clone)]
    struct RespawnObservation {
        pid: u32,
        journal: RestoreJournal,
        priority: Option<ProcessPriority>,
    }
    let respawn_observation: Arc<std::sync::Mutex<Option<RespawnObservation>>> =
        Arc::new(std::sync::Mutex::new(None));
    let obs_clone = Arc::clone(&respawn_observation);
    let journal_path = paths.restore_journal_path();
    let platform_clone = Arc::clone(&platform);
    manager.set_status_listener(Arc::new(move |snap| {
        if snap.restart_attempts == 1
            && let Some(new_pid) = snap.pid
        {
            let mut slot = obs_clone.lock().unwrap_or_else(|e| e.into_inner());
            if slot.is_none() {
                let journal =
                    RestoreJournal::load_from_path(&journal_path).expect("load journal at respawn");
                let priority = platform_clone.recorded_priority(new_pid);
                *slot = Some(RespawnObservation {
                    pid: new_pid,
                    journal,
                    priority,
                });
            }
        }
    }));

    let mut cfg = EngineConfig::new("restart_safety.gguf");
    cfg.port = free_loopback_port();
    // SAFETY: Protected by `ENV_LOCK.write()`.
    unsafe { std::env::set_var("SPEEDIA_FAKE_SRV_CRASH_AFTER_MS", "200") };

    let options = LifecycleOptions {
        idle_timeout_secs: None,
        auto_restart: AutoRestartConfig {
            enabled: true,
            max_attempts: 1,
            backoff_ms: 100,
        },
        startup_timeout_secs: 10,
        system_tuning: SystemTuningOptions {
            switch_power_plan: true,
            switch_power_plan_on_battery: false,
            process_priority: ProcessPriority::AboveNormal,
            dry_run: false,
        },
        ..LifecycleOptions::default()
    };

    let first_snap = manager.start(bin, cfg, options).expect("start");
    let first_pid = first_snap.pid.expect("first pid");

    assert!(
        wait_until(Duration::from_secs(8), || {
            matches!(manager.snapshot().status, EngineStatus::Failed { .. })
        }),
        "engine did not reach Failed after exhausting auto-restart: {:?}",
        manager.snapshot()
    );

    let obs = respawn_observation
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .expect("supervisor must emit a respawn snapshot with restart_attempts == 1 and new pid");
    assert_ne!(obs.pid, first_pid);
    assert!(
        !obs.journal.entries.is_empty(),
        "restore journal must retain active entries across auto-restart"
    );
    assert!(
        obs.journal
            .entries
            .iter()
            .all(|e| e.engine_pid == Some(obs.pid)),
        "all journal entries must reference respawned PID {}: {:?}",
        obs.pid,
        obs.journal.entries
    );
    assert_eq!(obs.priority, Some(ProcessPriority::AboveNormal));

    assert_eq!(
        platform.active_plan().map(|p| p.id).as_deref(),
        Some("381b4222-f694-41f0-9685-ff5bb260df2e")
    );
    assert!(!paths.restore_journal_path().exists());

    drop(manager);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn engine_mlock_failure_retries_without_mlock_and_warns() {
    let _env_guard = ENV_LOCK.write().unwrap_or_else(|e| e.into_inner());
    let _reset = EnvReset(&["SPEEDIA_FAKE_SRV_SIMULATE_MLOCK_FAIL"]);
    let bin = fake_server_binary();
    let (root, paths) = temp_paths("mlock_fallback");
    let platform = Arc::new(MockPlatform::windows_with_high_performance());
    platform.set_auto_register_pids(true);
    let guard = Arc::new(SystemGuard::new(
        paths.restore_journal_path(),
        platform.clone(),
        false,
    ));
    let manager = EngineManager::with_system_guard(paths.clone(), guard);

    let mut cfg = EngineConfig::new("mlock_model.gguf");
    cfg.port = free_loopback_port();
    cfg.mlock = true;
    // SAFETY: Protected by `ENV_LOCK.write()`.
    unsafe { std::env::set_var("SPEEDIA_FAKE_SRV_SIMULATE_MLOCK_FAIL", "1") };

    manager
        .start(bin, cfg, LifecycleOptions::default())
        .expect("start with mlock");

    assert!(
        wait_until(Duration::from_secs(6), || {
            let s = manager.snapshot();
            matches!(s.status, EngineStatus::Running { .. })
                && s.safety_warnings
                    .iter()
                    .any(|w| w.code == SafetyWarningCode::MlockFallback)
        }),
        "engine did not recover from mlock failure: {:?}",
        manager.snapshot()
    );

    assert!(
        !manager
            .snapshot()
            .command_args
            .iter()
            .any(|a| a == "--mlock")
    );
    manager.stop().expect("stop engine");
    assert!(!paths.restore_journal_path().exists());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn engine_simulated_crash_recovers_power_plan_on_reopen() {
    let _env_guard = ENV_LOCK.read().unwrap_or_else(|e| e.into_inner());
    let bin = fake_server_binary();
    let (root, paths) = temp_paths("crash_reopen");
    let platform = Arc::new(MockPlatform::windows_with_high_performance());
    platform.set_auto_register_pids(true);

    // Simulate a previous crashed session by applying directly and dropping without stop().
    let crashed_guard = SystemGuard::new(paths.restore_journal_path(), platform.clone(), false);
    crashed_guard.apply_for_engine(999_999, &SystemTuningOptions::default());
    assert_eq!(
        platform.active_plan().map(|p| p.id).as_deref(),
        Some("8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c")
    );
    drop(crashed_guard);
    platform.remove_running_pid(999_999);

    // Reopen SpeedIA: startup recovery restores Balanced and notifies user.
    let reopened_guard = Arc::new(SystemGuard::new(
        paths.restore_journal_path(),
        platform.clone(),
        false,
    ));
    let recovery = reopened_guard.recover_on_startup();
    assert!(recovery.found_pending_entries);
    assert!(recovery.recovered);
    assert_eq!(
        platform.active_plan().map(|p| p.id).as_deref(),
        Some("381b4222-f694-41f0-9685-ff5bb260df2e")
    );
    assert!(!paths.restore_journal_path().exists());

    // Subsequent engine launch works normally on the recovered state.
    let manager = EngineManager::with_system_guard(paths.clone(), reopened_guard);
    let mut cfg = EngineConfig::new("after_recovery.gguf");
    cfg.port = free_loopback_port();
    manager
        .start(bin, cfg, LifecycleOptions::default())
        .expect("start after recovery");
    assert!(wait_until(Duration::from_secs(5), || {
        matches!(manager.snapshot().status, EngineStatus::Running { .. })
    }));
    manager.stop().expect("stop");

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn second_engine_instance_on_same_data_dir_is_blocked_until_first_stops() {
    let _env_guard = ENV_LOCK.read().unwrap_or_else(|e| e.into_inner());
    let bin = fake_server_binary();
    let (root, paths) = temp_paths("dual_instance");
    let platform = Arc::new(MockPlatform::windows_with_high_performance());
    platform.set_auto_register_pids(true);

    let guard_a = Arc::new(SystemGuard::new(
        paths.restore_journal_path(),
        platform.clone(),
        false,
    ));
    let manager_a = EngineManager::with_system_guard(paths.clone(), guard_a);

    let mut cfg_a = EngineConfig::new("instance_a.gguf");
    cfg_a.port = free_loopback_port();
    manager_a
        .start(bin, cfg_a, LifecycleOptions::default())
        .expect("first instance starts");
    assert!(wait_until(Duration::from_secs(5), || {
        matches!(manager_a.snapshot().status, EngineStatus::Running { .. })
    }));

    // Second EngineManager targeting the exact same SpeediaPaths must be rejected.
    let guard_b = Arc::new(SystemGuard::new(
        paths.restore_journal_path(),
        platform.clone(),
        false,
    ));
    let manager_b = EngineManager::with_system_guard(paths.clone(), guard_b);
    let mut cfg_b = EngineConfig::new("instance_b.gguf");
    cfg_b.port = free_loopback_port();
    let err = manager_b
        .start(bin, cfg_b.clone(), LifecycleOptions::default())
        .expect_err("second concurrent instance must be blocked by InstanceLock");
    assert!(
        err.to_string().contains("already running"),
        "expected instance exclusion error, got: {err}"
    );

    // Stopping instance A releases the lock so instance B can start cleanly.
    manager_a.stop().expect("stop A");
    manager_b
        .start(bin, cfg_b, LifecycleOptions::default())
        .expect("instance B starts after A stops");
    assert!(wait_until(Duration::from_secs(5), || {
        matches!(manager_b.snapshot().status, EngineStatus::Running { .. })
    }));
    manager_b.stop().expect("stop B");

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn concurrent_stop_during_slow_start_does_not_leave_power_plan_unrestored() {
    let _env_guard = ENV_LOCK.read().unwrap_or_else(|e| e.into_inner());
    let bin = fake_server_binary();
    let (root, paths) = temp_paths("start_stop_race");
    let platform = Arc::new(MockPlatform::windows_with_high_performance());
    platform.set_auto_register_pids(true);
    platform.set_power_plan_delay_ms(250);

    let guard = Arc::new(SystemGuard::new(
        paths.restore_journal_path(),
        platform.clone(),
        false,
    ));
    let manager = Arc::new(EngineManager::with_system_guard(paths.clone(), guard));

    let mut cfg = EngineConfig::new("race.gguf");
    cfg.port = free_loopback_port();

    let mgr_for_start = Arc::clone(&manager);
    let bin_owned = bin.to_path_buf();
    let start_thread = std::thread::spawn(move || {
        mgr_for_start.start(&bin_owned, cfg, LifecycleOptions::default())
    });

    // Wait until start() has updated state to Starting (and is now blocked inside apply_for_engine).
    assert!(wait_until(Duration::from_secs(5), || {
        manager.snapshot().status == EngineStatus::Starting
    }));

    // Call stop() concurrently while start() is still applying OS tuning.
    manager.stop().expect("concurrent stop");
    let _ = start_thread.join().expect("start thread did not panic");

    // Because start() and stop() must be serialized, once stop() returns after start() entered
    // Starting, the engine MUST be Stopped, Balanced restored, and restore.json deleted.
    assert_eq!(
        manager.snapshot().status,
        EngineStatus::Stopped,
        "engine must be Stopped after serialized start+stop"
    );
    assert_eq!(
        platform.active_plan().map(|p| p.id).as_deref(),
        Some("381b4222-f694-41f0-9685-ff5bb260df2e"),
        "Windows power plan must be restored to Balanced, not left on High Performance"
    );
    assert!(
        !paths.restore_journal_path().exists(),
        "restore.json must be cleaned up after stop()"
    );

    // Now test two overlapping start() calls on the same EngineManager (e.g. rapid profile switch):
    // without lifecycle_lock they collide on InstanceLock or overwrite each other's supervisor.
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let m1 = Arc::clone(&manager);
    let m2 = Arc::clone(&manager);
    let b1 = Arc::clone(&barrier);
    let b2 = Arc::clone(&barrier);
    let bin1 = bin.to_path_buf();
    let bin2 = bin.to_path_buf();
    let mut cfg1 = EngineConfig::new("race_1.gguf");
    cfg1.port = free_loopback_port();
    let mut cfg2 = EngineConfig::new("race_2.gguf");
    cfg2.port = free_loopback_port();

    let t1 = std::thread::spawn(move || {
        b1.wait();
        m1.start(&bin1, cfg1, LifecycleOptions::default())
    });
    let t2 = std::thread::spawn(move || {
        b2.wait();
        m2.start(&bin2, cfg2, LifecycleOptions::default())
    });

    let r1 = t1.join().expect("start thread 1 did not panic");
    let r2 = t2.join().expect("start thread 2 did not panic");
    assert!(
        r1.is_ok() && r2.is_ok(),
        "serialized start() calls on the same manager must both succeed cleanly: r1={r1:?}, r2={r2:?}"
    );
    assert!(wait_until(Duration::from_secs(5), || {
        matches!(manager.snapshot().status, EngineStatus::Running { .. })
    }));
    manager.stop().expect("final stop");
    assert_eq!(
        platform.active_plan().map(|p| p.id).as_deref(),
        Some("381b4222-f694-41f0-9685-ff5bb260df2e")
    );
    assert!(!paths.restore_journal_path().exists());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn start_fails_fast_when_port_is_occupied_and_idle_timeout_suspends_when_slots_501() {
    let _env_guard = ENV_LOCK.write().unwrap_or_else(|e| e.into_inner());
    let _reset = EnvReset(&["SPEEDIA_FAKE_SRV_DISABLE_SLOTS"]);
    let bin = fake_server_binary();
    let (root, paths) = temp_paths("h11_port_and_slots");
    let platform = Arc::new(MockPlatform::windows_with_high_performance());
    platform.set_auto_register_pids(true);
    let guard = Arc::new(SystemGuard::new(
        paths.restore_journal_path(),
        platform.clone(),
        false,
    ));
    let manager = EngineManager::with_system_guard(paths.clone(), guard);

    // 1. Occupied port must fail fast before spawning llama-server.
    let occupied = std::net::TcpListener::bind("127.0.0.1:0").expect("bind occupied port");
    let occupied_port = occupied.local_addr().expect("addr").port();
    let mut occupied_cfg = EngineConfig::new("occupied.gguf");
    occupied_cfg.port = occupied_port;
    let err = manager
        .start(bin, occupied_cfg, LifecycleOptions::default())
        .expect_err("occupied port must fail fast before spawn");
    assert!(
        err.to_string().contains("in use") || err.to_string().contains("occupied"),
        "expected port-in-use error, got: {err}"
    );
    drop(occupied);

    // 2. When /slots returns 501 Not Implemented, idle_timeout must suspend instead of killing the server.
    // SAFETY: Protected by ENV_LOCK.write().
    unsafe { std::env::set_var("SPEEDIA_FAKE_SRV_DISABLE_SLOTS", "1") };
    let mut cfg = EngineConfig::new("no_slots.gguf");
    cfg.port = free_loopback_port();
    let options = LifecycleOptions {
        idle_timeout_secs: Some(1),
        ..LifecycleOptions::default()
    };
    let started = manager.start(bin, cfg, options).expect("start server");
    assert!(
        started.command_args.iter().any(|a| a == "--slots"),
        "expected --slots to be added when idle_timeout_secs is set and --slots is supported: {:?}",
        started.command_args
    );
    assert!(wait_until(Duration::from_secs(5), || {
        matches!(manager.snapshot().status, EngineStatus::Running { .. })
    }));

    // Wait well past the 1-second idle_timeout: server must remain Running and warn about /slots.
    std::thread::sleep(Duration::from_millis(1800));
    let snap = manager.snapshot();
    assert!(
        matches!(snap.status, EngineStatus::Running { .. }),
        "server must NOT be killed by idle_timeout when /slots returns 501: {snap:?}"
    );
    assert!(
        snap.last_note
            .as_deref()
            .is_some_and(|n| n.contains("/slots") || n.contains("501")),
        "expected visible warning note when /slots is unavailable, got: {:?}",
        snap.last_note
    );
    assert_eq!(
        snap.last_note_code,
        Some(speedia_engine::EngineNoteCode::IdleUnloadSuspendedSlotsHttp { status_code: 501 })
    );
    assert_eq!(snap.idle_remaining_secs, None);

    manager.stop().expect("stop");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn restart_refreshes_updated_system_guard_preferences() {
    let _env_guard = ENV_LOCK.read().unwrap_or_else(|e| e.into_inner());
    let bin = fake_server_binary();
    let (root, paths) = temp_paths("h09_restart_refresh");
    let platform = Arc::new(MockPlatform::windows_with_high_performance());
    platform.set_auto_register_pids(true);
    let guard = Arc::new(SystemGuard::new(
        paths.restore_journal_path(),
        platform.clone(),
        false,
    ));
    let manager = EngineManager::with_system_guard(paths.clone(), guard.clone());

    let mut cfg = EngineConfig::new("restart_prefs.gguf");
    cfg.port = free_loopback_port();
    let first = manager
        .start(bin, cfg, LifecycleOptions::default())
        .expect("start");
    let first_pid = first.pid.expect("first pid");
    assert_eq!(
        platform.recorded_priority(first_pid),
        Some(speedia_engine::EngineSettings::default().process_priority)
    );

    // Update user preferences to High priority and switch_power_plan = false, then call restart().
    guard.set_preferences(false, false, ProcessPriority::High, false);
    let restarted = manager
        .restart()
        .expect("restart with refreshed preferences");
    let second_pid = restarted.pid.expect("second pid");
    assert_eq!(
        platform.recorded_priority(second_pid),
        Some(ProcessPriority::High),
        "restart() must apply updated process_priority from SystemGuard"
    );
    assert_eq!(
        platform.active_plan().map(|p| p.id).as_deref(),
        Some("381b4222-f694-41f0-9685-ff5bb260df2e"),
        "restart() must respect updated switch_power_plan = false"
    );

    manager.stop().expect("stop");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn status_listener_can_call_manager_snapshot_without_deadlocking() {
    let _env_guard = ENV_LOCK.read().unwrap_or_else(|e| e.into_inner());
    let bin = fake_server_binary();
    let (root, paths) = temp_paths("h10_no_deadlock");
    let platform = Arc::new(MockPlatform::windows_with_high_performance());
    platform.set_auto_register_pids(true);
    let guard = Arc::new(SystemGuard::new(
        paths.restore_journal_path(),
        platform,
        false,
    ));
    let manager = Arc::new(EngineManager::with_system_guard(paths, guard));

    let running_observed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mgr_weak = Arc::downgrade(&manager);
    let observed_clone = Arc::clone(&running_observed);
    manager.set_status_listener(Arc::new(move |snap| {
        if let Some(mgr) = mgr_weak.upgrade() {
            // Re-entrantly reading manager.snapshot() inside status_listener deadlocks if
            // supervisor_loop holds state.lock() while invoking the listener!
            let reentrant = mgr.snapshot();
            if matches!(snap.status, EngineStatus::Running { .. })
                && matches!(reentrant.status, EngineStatus::Running { .. })
            {
                observed_clone.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
    }));

    let mut cfg = EngineConfig::new("reentrant.gguf");
    cfg.port = free_loopback_port();
    manager
        .start(bin, cfg, LifecycleOptions::default())
        .expect("start");

    let observed = wait_until(Duration::from_secs(3), || {
        running_observed.load(std::sync::atomic::Ordering::SeqCst)
    });
    if !observed {
        // Avoid hanging Drop if supervisor is deadlocked on state.lock() before failing.
        std::mem::forget(manager);
        let _ = std::fs::remove_dir_all(&root);
        panic!(
            "status_listener deadlocked calling manager.snapshot() during Starting -> Running transition"
        );
    }

    manager.stop().expect("stop");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn previous_session_mlock_log_does_not_trigger_false_mlock_fallback_in_new_run() {
    let _env_guard = ENV_LOCK.write().unwrap_or_else(|e| e.into_inner());
    let _reset = EnvReset(&[
        "SPEEDIA_FAKE_SRV_SIMULATE_MLOCK_FAIL",
        "SPEEDIA_FAKE_SRV_CRASH_AFTER_MS",
    ]);
    let bin = fake_server_binary();
    let (root, paths) = temp_paths("h14_mlock_seq");
    let manager = EngineManager::new(paths);

    // Run 1: trigger a real mlock failure so an mlock error line stays in the shared log ring buffer.
    let mut cfg1 = EngineConfig::new("mlock_session_1.gguf");
    cfg1.port = free_loopback_port();
    cfg1.mlock = true;
    // SAFETY: Protected by `ENV_LOCK.write()`.
    unsafe { std::env::set_var("SPEEDIA_FAKE_SRV_SIMULATE_MLOCK_FAIL", "1") };
    manager
        .start(bin, cfg1, LifecycleOptions::default())
        .expect("start session 1");
    assert!(
        wait_until(Duration::from_secs(5), || {
            matches!(manager.snapshot().status, EngineStatus::Running { .. })
        }),
        "session 1 should recover via mlock fallback: {:?}",
        manager.snapshot()
    );
    // SAFETY: Protected by `ENV_LOCK.write()`.
    unsafe { std::env::remove_var("SPEEDIA_FAKE_SRV_SIMULATE_MLOCK_FAIL") };
    manager.stop().expect("stop session 1");

    // Run 2: mlock succeeds, but process crashes for an unrelated reason (exit 42).
    // Clear CRASH_AFTER_MS right after start so a spurious retry would stay Running and be obvious.
    let mut cfg2 = EngineConfig::new("mlock_session_2.gguf");
    cfg2.port = free_loopback_port();
    cfg2.mlock = true;
    let opts2 = LifecycleOptions {
        auto_restart: AutoRestartConfig {
            enabled: false,
            ..AutoRestartConfig::default()
        },
        ..LifecycleOptions::default()
    };
    // SAFETY: Protected by `ENV_LOCK.write()`.
    unsafe { std::env::set_var("SPEEDIA_FAKE_SRV_CRASH_AFTER_MS", "100") };
    manager.start(bin, cfg2, opts2).expect("start session 2");
    // SAFETY: Protected by `ENV_LOCK.write()`.
    unsafe { std::env::remove_var("SPEEDIA_FAKE_SRV_CRASH_AFTER_MS") };

    assert!(
        wait_until(Duration::from_secs(5), || {
            let snap = manager.snapshot();
            matches!(
                snap.status,
                EngineStatus::Failed { .. } | EngineStatus::Running { .. }
            )
        }),
        "session 2 should settle into Failed (or wrongly Running on spurious mlock retry)"
    );
    // Give supervisor enough time to handle crash if it transiently reached Running before 100ms.
    let failed = wait_until(Duration::from_secs(2), || {
        matches!(manager.snapshot().status, EngineStatus::Failed { .. })
    });
    let snap2 = manager.snapshot();
    assert!(
        failed,
        "unrelated crash in session 2 must fail instead of spuriously retrying without --mlock: {snap2:?}"
    );
    assert!(
        !snap2
            .safety_warnings
            .iter()
            .any(|w| w.code == SafetyWarningCode::MlockFallback),
        "session 2 must not emit MlockFallback from session 1's log entries: {:?}",
        snap2.safety_warnings
    );

    manager.stop().expect("stop session 2");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn telemetry_sampler_reads_live_fake_server_metrics_and_stops_polling_when_idle() {
    use speedia_core::telemetry::TelemetryUnavailableCode;
    use speedia_engine::{TelemetrySampler, is_engine_status_active};
    use speedia_platform::MockPlatform;
    use std::sync::Arc;

    let _env_guard = ENV_LOCK.write().unwrap_or_else(|e| e.into_inner());
    let _reset = EnvReset(&[
        "SPEEDIA_FAKE_SRV_NO_METRICS",
        "SPEEDIA_FAKE_SRV_PREDICTED_TPS",
        "SPEEDIA_FAKE_SRV_PROMPT_TPS",
    ]);
    let bin = fake_server_binary();
    let (root, paths) = temp_paths("stage6_telemetry_live");
    let platform = Arc::new(MockPlatform::windows_with_high_performance());
    let guard = Arc::new(speedia_platform::SystemGuard::new(
        paths.restore_journal_path(),
        platform.clone(),
        true,
    ));
    let manager = Arc::new(EngineManager::with_system_guard(paths, guard));
    let sampler = TelemetrySampler::with_interval(
        Arc::clone(&manager),
        platform.clone(),
        Duration::from_millis(40),
    );

    let sampler_for_listener = Arc::new(sampler);
    let listener_sampler = Arc::clone(&sampler_for_listener);
    manager.set_status_listener(Arc::new(move |snap| {
        listener_sampler.set_engine_active(is_engine_status_active(&snap.status));
    }));

    // Idle before start -> ZERO polling
    std::thread::sleep(Duration::from_millis(120));
    assert_eq!(sampler_for_listener.sample_count(), 0);
    assert_eq!(platform.hardware_telemetry_call_count(), 0);

    // Start fake_llama_server -> --metrics detected via --help and passed automatically
    let mut cfg = EngineConfig::new("telemetry_demo.gguf");
    cfg.port = free_loopback_port();
    manager
        .start(bin, cfg, LifecycleOptions::default())
        .expect("start fake server with metrics");

    assert!(
        wait_until(Duration::from_secs(5), || {
            let snap = manager.snapshot();
            matches!(snap.status, EngineStatus::Running { .. }) && snap.metrics_enabled
        }),
        "fake server should become Running with metrics_enabled=true: {:?}",
        manager.snapshot()
    );
    assert!(
        manager
            .snapshot()
            .command_args
            .iter()
            .any(|a| a == "--metrics"),
        "expected --metrics flag from catalog: {:?}",
        manager.snapshot().command_args
    );

    // Wait for sampler to read real Prometheus /metrics from 127.0.0.1
    assert!(
        wait_until(Duration::from_secs(5), || {
            sampler_for_listener
                .snapshot()
                .latest
                .as_ref()
                .is_some_and(|s| s.tokens_per_sec.is_known())
        }),
        "telemetry sampler should capture tokens/s from /metrics: {:?}",
        sampler_for_listener.snapshot()
    );

    let latest = sampler_for_listener
        .snapshot()
        .latest
        .expect("latest sample");
    assert_eq!(latest.tokens_per_sec.as_option(), Some(&42.5));
    assert_eq!(latest.prompt_tokens_per_sec.as_option(), Some(&185.0));
    assert!(latest.system_ram_used_bytes.is_known());
    assert!(latest.system_cpu_percent.is_known());
    assert!(latest.engine_pid.is_some());
    assert_eq!(latest.tokens_unavailable_code, None);

    // Stop engine with panel closed -> polling must halt completely
    manager.stop().expect("stop fake server");
    std::thread::sleep(Duration::from_millis(100));
    let samples_after_stop = sampler_for_listener.sample_count();
    std::thread::sleep(Duration::from_millis(160));
    assert_eq!(
        sampler_for_listener.sample_count(),
        samples_after_stop,
        "telemetry sampler must stop polling once engine stops and panel is closed"
    );

    // Test build without --metrics support (probe misses --metrics)
    let (root2, paths2) = temp_paths("stage6_telemetry_no_metrics");
    let guard2 = Arc::new(speedia_platform::SystemGuard::new(
        paths2.restore_journal_path(),
        platform.clone(),
        true,
    ));
    let manager2 = Arc::new(EngineManager::with_system_guard(paths2, guard2));
    // SAFETY: Protected by `ENV_LOCK.write()`.
    unsafe { std::env::set_var("SPEEDIA_FAKE_SRV_NO_METRICS", "1") };
    let mut cfg2 = EngineConfig::new("no_metrics_demo.gguf");
    cfg2.port = free_loopback_port();
    manager2
        .start(bin, cfg2, LifecycleOptions::default())
        .expect("start fake server without metrics");
    // SAFETY: Protected by `ENV_LOCK.write()`.
    unsafe { std::env::remove_var("SPEEDIA_FAKE_SRV_NO_METRICS") };

    assert!(wait_until(Duration::from_secs(5), || {
        matches!(manager2.snapshot().status, EngineStatus::Running { .. })
    }));
    assert!(!manager2.snapshot().metrics_enabled);
    assert!(
        !manager2
            .snapshot()
            .command_args
            .iter()
            .any(|a| a == "--metrics")
    );

    let sampler2 = TelemetrySampler::with_interval(
        Arc::clone(&manager2),
        platform.clone(),
        Duration::from_millis(40),
    );
    let sample2 = sampler2.sample_once_now();
    assert!(!sample2.tokens_per_sec.is_known());
    assert_eq!(
        sample2.tokens_unavailable_code,
        Some(TelemetryUnavailableCode::MetricsUnsupportedByBuild)
    );

    sampler2.shutdown();
    sampler_for_listener.shutdown();
    manager2.stop().expect("stop server 2");
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&root2);
}

#[test]
fn spd_01_api_key_ephemeral_protects_slots_and_metrics_without_leaking() {
    use speedia_engine::telemetry::TelemetrySampler;

    let _env_guard = ENV_LOCK.read().unwrap_or_else(|e| e.into_inner());
    let bin = fake_server_binary();
    let (root, paths) = temp_paths("spd01_api_key");
    let manager = Arc::new(EngineManager::new(paths));
    let platform = Arc::new(MockPlatform::windows_with_high_performance());

    // 1. Default require_api_key = true launches with ephemeral --api-key, redacted everywhere.
    let mut cfg = EngineConfig::new("protected_demo.gguf");
    cfg.port = free_loopback_port();
    let port = cfg.port;
    let opts = LifecycleOptions {
        idle_timeout_secs: Some(60),
        require_api_key: true,
        ..LifecycleOptions::default()
    };
    let started = manager
        .start(bin, cfg, opts)
        .expect("start protected server");
    assert!(started.api_key_protected);
    let api_key = manager
        .active_api_key()
        .expect("active_api_key must exist when protected");
    assert_eq!(api_key.len(), 64);

    assert!(wait_until(Duration::from_secs(5), || {
        matches!(manager.snapshot().status, EngineStatus::Running { .. })
    }));

    // Unauthenticated direct request to /metrics and /slots MUST fail with 401.
    let raw_client = reqwest::blocking::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(2))
        .build()
        .expect("client");
    let unauth_metrics = raw_client
        .get(format!("http://127.0.0.1:{port}/metrics"))
        .send()
        .expect("unauth metrics");
    assert_eq!(unauth_metrics.status().as_u16(), 401);
    let unauth_slots = raw_client
        .get(format!("http://127.0.0.1:{port}/slots"))
        .send()
        .expect("unauth slots");
    assert_eq!(unauth_slots.status().as_u16(), 401);

    // TelemetrySampler must authenticate with the active key and read tok/s cleanly.
    let sampler =
        TelemetrySampler::with_interval(Arc::clone(&manager), platform, Duration::from_millis(40));
    let sample = sampler.sample_once_now();
    assert!(
        sample.tokens_per_sec.is_known(),
        "telemetry must succeed with Bearer API key, got: {sample:?}"
    );
    sampler.shutdown();

    // Verify the raw secret NEVER appears in command_args, command_line, or logs.
    let snap = manager.snapshot();
    assert!(!snap.command_args.iter().any(|a| a.contains(&api_key)));
    assert!(
        !snap
            .command_line
            .as_deref()
            .unwrap_or("")
            .contains(&api_key)
    );
    let logs = manager.logs_since(None, 500);
    assert!(
        !logs.lines.iter().any(|l| l.line.contains(&api_key)),
        "API key leaked into engine logs!"
    );

    manager.stop().expect("stop protected server");
    assert!(manager.active_api_key().is_none());
    assert!(!manager.snapshot().api_key_protected);

    // 2. When require_api_key = false, server starts without --api-key.
    let mut cfg_open = EngineConfig::new("open_demo.gguf");
    cfg_open.port = free_loopback_port();
    let open_port = cfg_open.port;
    let open_opts = LifecycleOptions {
        require_api_key: false,
        ..LifecycleOptions::default()
    };
    let open_snap = manager
        .start(bin, cfg_open, open_opts)
        .expect("start open server");
    assert!(!open_snap.api_key_protected);
    assert!(manager.active_api_key().is_none());
    assert!(wait_until(Duration::from_secs(5), || {
        matches!(manager.snapshot().status, EngineStatus::Running { .. })
    }));
    let open_metrics = raw_client
        .get(format!("http://127.0.0.1:{open_port}/metrics"))
        .send()
        .expect("open metrics");
    assert_eq!(open_metrics.status().as_u16(), 200);

    manager.stop().expect("stop open server");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn router_bridge_opt_in_lifecycle_live_toggle_restart_and_crash_cleanup() {
    use speedia_engine::{ENGINE_SESSION_SCHEMA_V1, EngineSessionBridgeFile};

    let _env_guard = ENV_LOCK.write().unwrap_or_else(|e| e.into_inner());
    let _reset = EnvReset(&["SPEEDIA_FAKE_SRV_CRASH_AFTER_MS"]);
    let bin = fake_server_binary();
    let (root, paths) = temp_paths("router_bridge_llama");
    let session_path = paths.engine_session_path();
    let manager = Arc::new(EngineManager::new(paths.clone()));

    let raw_client = reqwest::blocking::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(2))
        .build()
        .expect("client");

    // 1. Default opt-in = false with SPD-01 active MUST NOT write engine_session.json.
    let mut cfg = EngineConfig::new("bridge_off.gguf");
    cfg.port = free_loopback_port();
    let opts_off = LifecycleOptions::default();
    assert!(!opts_off.allow_local_router_bridge);
    assert!(opts_off.require_api_key);
    let snap_off = manager
        .start(bin, cfg, opts_off)
        .expect("start with bridge off");
    assert!(snap_off.api_key_protected);
    assert!(!snap_off.router_bridge_active);
    assert!(wait_until(Duration::from_secs(5), || {
        matches!(manager.snapshot().status, EngineStatus::Running { .. })
    }));
    assert!(
        !session_path.exists(),
        "engine_session.json must NEVER be created when allow_local_router_bridge is false"
    );

    // 2. Live toggle ON creates valid session file immediately WITHOUT restarting child PID.
    let pid_before = manager.snapshot().pid.expect("running pid");
    let live_on = manager.set_router_bridge_enabled(true);
    assert!(live_on.router_bridge_active);
    assert_eq!(live_on.pid, Some(pid_before));
    assert!(session_path.is_file());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&session_path)
            .expect("session metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    let raw_json = std::fs::read_to_string(&session_path).expect("read session file");
    let session: EngineSessionBridgeFile =
        serde_json::from_str(&raw_json).expect("parse engine_session.json");
    assert_eq!(session.schema, ENGINE_SESSION_SCHEMA_V1);
    assert_eq!(session.engine_kind, speedia_engine::EngineKind::LlamaCpp);
    assert_eq!(session.host, "127.0.0.1");
    assert_eq!(session.pid, pid_before);
    assert!(session.started_at_unix_ms > 0);
    let session_key = session.api_key.clone().expect("api_key present");
    assert_eq!(session_key.len(), 64);
    assert_eq!(Some(session_key.clone()), manager.active_api_key());

    // Key from engine_session.json authenticates protected /metrics endpoint.
    let auth_metrics = raw_client
        .get(format!("http://127.0.0.1:{}/metrics", session.port))
        .bearer_auth(&session_key)
        .send()
        .expect("auth metrics");
    assert_eq!(auth_metrics.status().as_u16(), 200);

    // Debug/Display and engine logs/snapshots never expose raw key.
    assert!(!format!("{session:?}").contains(&session_key));
    assert!(!format!("{session}").contains(&session_key));
    let logs = manager.logs_since(None, 500);
    assert!(!logs.lines.iter().any(|l| l.line.contains(&session_key)));
    assert!(
        !serde_json::to_string(&manager.snapshot())
            .expect("serialize snapshot")
            .contains(&session_key)
    );

    // 3. Live toggle OFF immediately removes engine_session.json without restarting child PID.
    let live_off = manager.set_router_bridge_enabled(false);
    assert!(!live_off.router_bridge_active);
    assert_eq!(live_off.pid, Some(pid_before));
    assert!(!session_path.exists());

    // 4. Stop removes session file cleanly when bridge is enabled.
    let _ = manager.set_router_bridge_enabled(true);
    assert!(session_path.is_file());
    let stopped = manager.stop().expect("stop");
    assert!(!stopped.router_bridge_active);
    assert!(!session_path.exists());

    // 5. Auto-restart updates engine_session.json with new PID and monotonic timestamp.
    let mut cfg_restart = EngineConfig::new("bridge_restart.gguf");
    cfg_restart.port = free_loopback_port();
    let restart_opts = LifecycleOptions {
        auto_restart: AutoRestartConfig {
            enabled: true,
            max_attempts: 1,
            backoff_ms: 80,
        },
        allow_local_router_bridge: true,
        require_api_key: true,
        ..LifecycleOptions::default()
    };
    // SAFETY: Protected by `ENV_LOCK.write()`.
    unsafe { std::env::set_var("SPEEDIA_FAKE_SRV_CRASH_AFTER_MS", "250") };
    manager
        .start(bin, cfg_restart, restart_opts)
        .expect("start crash-restart server");
    let first_session: EngineSessionBridgeFile =
        serde_json::from_str(&std::fs::read_to_string(&session_path).expect("read first session"))
            .expect("parse first session");
    // SAFETY: Protected by `ENV_LOCK.write()`.
    unsafe { std::env::remove_var("SPEEDIA_FAKE_SRV_CRASH_AFTER_MS") };

    assert!(
        wait_until(Duration::from_secs(6), || {
            let Ok(raw) = std::fs::read_to_string(&session_path) else {
                return false;
            };
            let Ok(s) = serde_json::from_str::<EngineSessionBridgeFile>(&raw) else {
                return false;
            };
            s.pid != first_session.pid && s.started_at_unix_ms > first_session.started_at_unix_ms
        }),
        "auto-restart must refresh engine_session.json with new pid and advancing timestamp"
    );
    manager.stop().expect("stop after restart");
    assert!(!session_path.exists());

    // 6. Unexpected crash without auto-restart removes engine_session.json.
    let mut cfg_crash = EngineConfig::new("bridge_crash.gguf");
    cfg_crash.port = free_loopback_port();
    let crash_opts = LifecycleOptions {
        allow_local_router_bridge: true,
        require_api_key: true,
        ..LifecycleOptions::default()
    };
    // SAFETY: Protected by `ENV_LOCK.write()`.
    unsafe { std::env::set_var("SPEEDIA_FAKE_SRV_CRASH_AFTER_MS", "150") };
    manager
        .start(bin, cfg_crash, crash_opts)
        .expect("start crash server");
    assert!(session_path.is_file());
    // SAFETY: Protected by `ENV_LOCK.write()`.
    unsafe { std::env::remove_var("SPEEDIA_FAKE_SRV_CRASH_AFTER_MS") };

    assert!(wait_until(Duration::from_secs(5), || {
        matches!(manager.snapshot().status, EngineStatus::Failed { .. })
    }));
    assert!(
        !session_path.exists(),
        "engine_session.json must be removed after unexpected process crash"
    );

    manager.stop().expect("cleanup");
    let _ = std::fs::remove_dir_all(&root);
}
