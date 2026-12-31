use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use speedia_core::engine_config::{EngineConfig, format_command_line};
use speedia_core::gguf::read_model_info;
use speedia_core::planner::KvCacheType;
use speedia_core::restore::SystemTuningOptions;
use speedia_engine::{
    AutoRestartConfig, BenchCacheIdentity, DEFAULT_HOST, DEFAULT_OLLAMA_PORT, DEFAULT_PORT,
    EngineManager, EngineStatus, LifecycleOptions, PartialCacheNotice, SpeediaPaths,
    build_ollama_env, discover_ollama_binary, ollama_exe_name, probe_llama_server_for_paths,
    resolve_active_server_binary, resolve_bench_cache_identity, validate_ollama_model_name,
};
use speedia_platform::{InstanceLock, SystemGuard, current_platform};

use crate::args::{CliEngineKind, RunArgs};
use crate::commands::profile::{
    CliProfileResolutionContext, CliProfileSource, resolve_profile_by_id,
};
use crate::commands::system::{print_recovery_report, run_startup_recovery_if_applicable};
use crate::format::format_dry_run_safety_output;
use crate::{gather_hardware_for_paths, load_cli_profiles, load_cli_settings, resolve_cli_paths};

pub(crate) fn resolve_cli_router_bridge(
    router_bridge: bool,
    no_router_bridge: bool,
    settings_default: bool,
) -> bool {
    if router_bridge {
        true
    } else if no_router_bridge {
        false
    } else {
        settings_default
    }
}

pub(crate) fn handle_run_ollama_command(args: RunArgs, paths: SpeediaPaths) -> ExitCode {
    let settings = load_cli_settings(&paths);
    let explicit_bin = args
        .engine_bin
        .as_deref()
        .or(settings.ollama_binary_path.as_deref());
    let discovered_bin = discover_ollama_binary(explicit_bin);
    let binary = match discovered_bin {
        Some(bin) => bin,
        None if args.dry_run && explicit_bin.is_none() => PathBuf::from(ollama_exe_name()),
        None => {
            if let Some(custom) = explicit_bin {
                eprintln!(
                    "Cannot launch Ollama: explicit binary path '{}' is missing or invalid.",
                    custom.display()
                );
            } else {
                eprintln!(
                    "Cannot launch Ollama: '{}' binary was not found. Install Ollama or pass --engine-bin <path>.",
                    ollama_exe_name()
                );
            }
            return ExitCode::FAILURE;
        }
    };

    let model_name = args
        .model
        .as_ref()
        .map(|p| p.to_string_lossy().trim().to_owned())
        .filter(|s| !s.is_empty());
    if let Some(ref name) = model_name
        && let Err(err) = validate_ollama_model_name(name)
    {
        eprintln!("Invalid Ollama model name '{name}': {err}");
        return ExitCode::FAILURE;
    }

    let default_port = if settings.ollama_port == 0 {
        DEFAULT_OLLAMA_PORT
    } else {
        settings.ollama_port
    };
    let kv = args.kv_type.map(KvCacheType::from);
    let mut resolved_profile_info: Option<(String, CliProfileSource, Option<PartialCacheNotice>)> =
        None;
    let mut config = if let Some(ref profile_id) = args.profile {
        let store = load_cli_profiles(&paths);
        let hardware = gather_hardware_for_paths(&paths, None);
        let cache_identity = BenchCacheIdentity::default();
        let resolution_ctx = CliProfileResolutionContext {
            paths: &paths,
            hardware: &hardware,
            model: None,
            server_probe: None,
            cache_identity: &cache_identity,
            host: args.host.as_deref().unwrap_or(DEFAULT_HOST),
            port: args.port.unwrap_or(default_port),
        };
        let resolved = match resolve_profile_by_id(&store, profile_id, &resolution_ctx) {
            Ok(p) => p,
            Err(err) => {
                eprintln!("Cannot resolve profile '{profile_id}': {err}");
                return ExitCode::FAILURE;
            }
        };
        resolved_profile_info = Some((
            resolved.profile.id.clone(),
            resolved.source,
            resolved.partial_cache.clone(),
        ));
        let mut cfg = resolved
            .profile
            .config_for_model(model_name.as_deref().unwrap_or_default());
        cfg.host = DEFAULT_HOST.to_owned();
        cfg.port = default_port;
        cfg
    } else {
        EngineConfig {
            model_path: model_name.clone().unwrap_or_default(),
            host: DEFAULT_HOST.to_owned(),
            port: default_port,
            ..EngineConfig::default()
        }
    };

    if let Some(host) = args.host {
        config.host = host;
    }
    if let Some(port) = args.port {
        config.port = port;
    }
    if let Some(ctx) = args.ctx {
        config.ctx_size = Some(ctx);
    }
    if let Some(threads) = args.threads {
        config.threads = Some(threads);
    }
    if let Some(ngl) = args.ngl {
        config.gpu_layers = Some(ngl);
    }
    if let Some(batch) = args.batch {
        config.batch_size = Some(batch);
    }
    if let Some(ubatch) = args.ubatch {
        config.ubatch_size = Some(ubatch);
    }
    if let Some(fa) = args.flash_attn {
        config.flash_attn = Some(fa.into());
    }
    if let Some(kv_val) = kv {
        config.cache_type_k = Some(kv_val);
        config.cache_type_v = Some(kv_val);
    }
    if args.no_mmap {
        config.no_mmap = true;
    }
    if args.mlock {
        config.mlock = true;
    }
    if args.cpu_moe {
        config.cpu_moe = true;
    }
    if let Some(n_cpu_moe) = args.n_cpu_moe {
        config.n_cpu_moe = Some(n_cpu_moe);
    }

    let built = match build_ollama_env(
        &binary.to_string_lossy(),
        &config,
        model_name.as_deref(),
        args.idle_timeout,
    ) {
        Ok(b) => b,
        Err(err) => {
            eprintln!("Invalid Ollama configuration: {err}");
            return ExitCode::FAILURE;
        }
    };

    let instance_lock = if args.dry_run {
        None
    } else {
        match InstanceLock::try_acquire(&paths.config_dir) {
            Ok(lock) => Some(lock),
            Err(err) => {
                eprintln!("Cannot start engine: {err}");
                return ExitCode::FAILURE;
            }
        }
    };

    let tuning = SystemTuningOptions {
        switch_power_plan: !args.no_power_plan,
        switch_power_plan_on_battery: args.allow_power_plan_on_battery,
        process_priority: args.priority.into(),
        dry_run: args.dry_run || args.system_dry_run,
    };
    let guard = Arc::new(SystemGuard::new(
        paths.restore_journal_path(),
        Arc::from(current_platform()),
        tuning.dry_run,
    ));

    if let Some(recovery) = run_startup_recovery_if_applicable(&guard, tuning.dry_run) {
        eprintln!(
            "Notice: detected pending restore journal entries from a previous unexpected shutdown."
        );
        print_recovery_report(&recovery);
    }

    let manager = EngineManager::with_system_guard(paths, Arc::clone(&guard));
    if let Some(lock) = instance_lock {
        manager.adopt_instance_lock(lock);
    }

    println!("Engine: ollama");
    if let Some(ref name) = model_name {
        println!("Model: {name}");
    }
    if let Some((profile_id, source, _)) = &resolved_profile_info {
        println!("Profile: {profile_id} (source: {})", source.as_label());
    }
    println!("Environment:");
    for (k, v) in &built.env_vars {
        println!("  {k}={v}");
    }
    println!("Command: {}", format_command_line(&built.args));
    for omitted in &built.omitted_flags {
        eprintln!(
            "Note: parameter '{}' ({}) not applied with Ollama: {}",
            omitted.flag, omitted.param, omitted.reason
        );
    }

    if args.dry_run {
        print!("{}", format_dry_run_safety_output(&guard, &tuning));
        return ExitCode::SUCCESS;
    }

    let ctrl_c_pressed = Arc::new(AtomicBool::new(false));
    let ctrl_c_flag = Arc::clone(&ctrl_c_pressed);
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<()>(1);
    std::thread::spawn(move || {
        if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            rt.block_on(async move {
                let first = tokio::signal::ctrl_c();
                tokio::pin!(first);
                let _ = ready_tx.send(());
                let _ = first.await;
                ctrl_c_flag.store(true, Ordering::SeqCst);
                while tokio::signal::ctrl_c().await.is_ok() {
                    ctrl_c_flag.store(true, Ordering::SeqCst);
                }
            });
        } else {
            let _ = ready_tx.send(());
        }
    });
    let _ = ready_rx.recv_timeout(Duration::from_secs(2));

    let allow_local_router_bridge = resolve_cli_router_bridge(
        args.router_bridge,
        args.no_router_bridge,
        settings.allow_local_router_bridge,
    );
    let options = LifecycleOptions {
        idle_timeout_secs: args.idle_timeout,
        auto_restart: AutoRestartConfig {
            enabled: args.auto_restart,
            max_attempts: args.max_restarts,
            backoff_ms: 500,
        },
        startup_timeout_secs: 120,
        system_tuning: tuning,
        require_api_key: true,
        allow_local_router_bridge,
    };

    if let Err(err) = manager.start_ollama(&binary, config, model_name, options) {
        eprintln!("Failed to start Ollama: {err}");
        return ExitCode::FAILURE;
    }

    let mut next_seq = 1_u64;
    let mut announced_running = false;
    let mut exit_code = ExitCode::SUCCESS;

    loop {
        let log_snap = manager.logs_since(Some(next_seq), 200);
        next_seq = log_snap.next_seq;
        for entry in log_snap.lines {
            println!("[{:?}] {}", entry.stream, entry.line);
        }

        let snap = manager.snapshot();
        match &snap.status {
            EngineStatus::Running { pid, endpoint } if !announced_running => {
                announced_running = true;
                println!(
                    "Ollama ready at {endpoint} (PID: {}). Press Ctrl+C to stop.",
                    pid.map_or_else(|| "unknown".to_owned(), |p| p.to_string())
                );
            }
            EngineStatus::Stopped => {
                if let Some(note) = &snap.last_note {
                    println!("Engine stopped: {note}");
                }
                break;
            }
            EngineStatus::Failed { reason } => {
                eprintln!("Engine failed: {reason}");
                exit_code = ExitCode::FAILURE;
                break;
            }
            _ => {}
        }

        if ctrl_c_pressed.load(Ordering::SeqCst) {
            println!("Stopping Ollama...");
            let _ = manager.stop();
            break;
        }

        std::thread::sleep(Duration::from_millis(200));
    }

    let final_logs = manager.logs_since(Some(next_seq), 200);
    for entry in final_logs.lines {
        println!("[{:?}] {}", entry.stream, entry.line);
    }

    exit_code
}

pub(crate) fn handle_run_command(args: RunArgs) -> ExitCode {
    let Ok(paths) = resolve_cli_paths() else {
        return ExitCode::FAILURE;
    };
    if args.engine == CliEngineKind::Ollama {
        return handle_run_ollama_command(args, paths);
    }
    let Some(model_path) = args.model.clone() else {
        eprintln!(
            "Missing required GGUF model path. Pass a local .gguf file or use `--engine ollama`."
        );
        return ExitCode::FAILURE;
    };
    let binary = match resolve_active_server_binary(&paths, args.engine_bin.as_deref()) {
        Ok(bin) => bin,
        Err(err) => {
            eprintln!("Cannot launch engine: {err}");
            return ExitCode::FAILURE;
        }
    };

    let settings = load_cli_settings(&paths);
    let allow_local_router_bridge = resolve_cli_router_bridge(
        args.router_bridge,
        args.no_router_bridge,
        settings.allow_local_router_bridge,
    );

    let kv = args.kv_type.map(KvCacheType::from);
    let mut resolved_profile_info: Option<(String, CliProfileSource, Option<PartialCacheNotice>)> =
        None;
    let mut config = if let Some(ref profile_id) = args.profile {
        let store = load_cli_profiles(&paths);
        let model_info = match read_model_info(&model_path) {
            Ok(m) => m,
            Err(err) => {
                eprintln!("Error reading model '{}': {err}", model_path.display());
                return ExitCode::FAILURE;
            }
        };
        let hardware = gather_hardware_for_paths(&paths, Some(&binary));
        let server_probe = probe_llama_server_for_paths(&paths, &binary).ok();
        let cache_identity =
            resolve_bench_cache_identity(&paths, Some(&binary), server_probe.as_ref());
        let resolution_ctx = CliProfileResolutionContext {
            paths: &paths,
            hardware: &hardware,
            model: Some(&model_info),
            server_probe: server_probe.as_ref(),
            cache_identity: &cache_identity,
            host: args.host.as_deref().unwrap_or(&settings.host),
            port: args.port.unwrap_or(settings.port),
        };
        let resolved = match resolve_profile_by_id(&store, profile_id, &resolution_ctx) {
            Ok(p) => p,
            Err(err) => {
                eprintln!("Cannot resolve profile '{profile_id}': {err}");
                return ExitCode::FAILURE;
            }
        };
        resolved_profile_info = Some((
            resolved.profile.id.clone(),
            resolved.source,
            resolved.partial_cache.clone(),
        ));
        resolved
            .profile
            .config_for_model(&model_path.to_string_lossy())
    } else {
        let mut base = EngineConfig::new(model_path.to_string_lossy().into_owned());
        base.host = DEFAULT_HOST.to_owned();
        base.port = DEFAULT_PORT;
        base
    };

    if let Some(host) = args.host {
        config.host = host;
    }
    if let Some(port) = args.port {
        config.port = port;
    }
    if let Some(ctx) = args.ctx {
        config.ctx_size = Some(ctx);
    }
    if let Some(threads) = args.threads {
        config.threads = Some(threads);
    }
    if let Some(ngl) = args.ngl {
        config.gpu_layers = Some(ngl);
    }
    if let Some(batch) = args.batch {
        config.batch_size = Some(batch);
    }
    if let Some(ubatch) = args.ubatch {
        config.ubatch_size = Some(ubatch);
    }
    if let Some(fa) = args.flash_attn {
        config.flash_attn = Some(fa.into());
    }
    if let Some(kv_val) = kv {
        config.cache_type_k = Some(kv_val);
        config.cache_type_v = Some(kv_val);
    }
    if args.no_mmap {
        config.no_mmap = true;
    }
    if args.mlock {
        config.mlock = true;
    }
    if args.cpu_moe {
        config.cpu_moe = true;
    }
    if let Some(n_cpu_moe) = args.n_cpu_moe {
        config.n_cpu_moe = Some(n_cpu_moe);
    }

    let instance_lock = if args.dry_run {
        None
    } else {
        match InstanceLock::try_acquire(&paths.config_dir) {
            Ok(lock) => Some(lock),
            Err(err) => {
                eprintln!("Cannot start engine: {err}");
                return ExitCode::FAILURE;
            }
        }
    };

    let tuning = SystemTuningOptions {
        switch_power_plan: !args.no_power_plan,
        switch_power_plan_on_battery: args.allow_power_plan_on_battery,
        process_priority: args.priority.into(),
        dry_run: args.dry_run || args.system_dry_run,
    };
    let guard = Arc::new(SystemGuard::new(
        paths.restore_journal_path(),
        Arc::from(current_platform()),
        tuning.dry_run,
    ));

    if let Some(recovery) = run_startup_recovery_if_applicable(&guard, tuning.dry_run) {
        eprintln!(
            "Notice: detected pending restore journal entries from a previous unexpected shutdown."
        );
        print_recovery_report(&recovery);
    }

    let manager = EngineManager::with_system_guard(paths, Arc::clone(&guard));
    if let Some(lock) = instance_lock {
        manager.adopt_instance_lock(lock);
    }
    let preview = match manager.preview_command(&binary, &config) {
        Ok(res) => res,
        Err(err) => {
            eprintln!("Invalid command configuration: {err}");
            return ExitCode::FAILURE;
        }
    };

    if let Some((profile_id, source, partial_cache)) = &resolved_profile_info {
        match (source, partial_cache) {
            (CliProfileSource::Cache, Some(notice)) => {
                println!(
                    "Profile: {profile_id} (source: partial cache, {} of {} steps)",
                    notice.steps_done, notice.steps_total
                );
                println!(
                    "Notice: partial result ({} of {} steps); run `speedia-cli bench --resume` to complete it.",
                    notice.steps_done, notice.steps_total
                );
            }
            (CliProfileSource::Heuristic, _) => {
                println!("Profile: {profile_id} (source: heuristic profile, no cached autotune)");
            }
            _ => {
                println!("Profile: {profile_id} (source: {})", source.as_label());
            }
        }
    }
    println!("Command: {}", format_command_line(&preview.args));
    for omitted in &preview.omitted_flags {
        eprintln!(
            "Warning: omitted unsupported flag '{}' ({}): {}",
            omitted.flag, omitted.param, omitted.reason
        );
    }

    if args.dry_run {
        print!("{}", format_dry_run_safety_output(&guard, &tuning));
        return ExitCode::SUCCESS;
    }

    // Arm the Ctrl+C handler BEFORE starting the engine (and keep it active across shutdown)
    // so early or repeated Ctrl+C presses never abort before SystemGuard::restore_all() finishes.
    let ctrl_c_pressed = Arc::new(AtomicBool::new(false));
    let ctrl_c_flag = Arc::clone(&ctrl_c_pressed);
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<()>(1);
    std::thread::spawn(move || {
        if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            rt.block_on(async move {
                let first = tokio::signal::ctrl_c();
                tokio::pin!(first);
                let _ = ready_tx.send(());
                let _ = first.await;
                ctrl_c_flag.store(true, Ordering::SeqCst);
                // Continue swallowing subsequent Ctrl+C signals while manager.stop() restores OS state.
                while tokio::signal::ctrl_c().await.is_ok() {
                    ctrl_c_flag.store(true, Ordering::SeqCst);
                }
            });
        } else {
            let _ = ready_tx.send(());
        }
    });
    let _ = ready_rx.recv_timeout(Duration::from_secs(2));

    let options = LifecycleOptions {
        idle_timeout_secs: args.idle_timeout,
        auto_restart: AutoRestartConfig {
            enabled: args.auto_restart,
            max_attempts: args.max_restarts,
            backoff_ms: 500,
        },
        startup_timeout_secs: 120,
        system_tuning: tuning,
        require_api_key: true,
        allow_local_router_bridge,
    };

    if let Err(err) = manager.start(&binary, config, options) {
        eprintln!("Failed to start engine: {err}");
        return ExitCode::FAILURE;
    }

    let mut next_seq = 1_u64;
    let mut announced_running = false;
    let mut exit_code = ExitCode::SUCCESS;

    loop {
        let log_snap = manager.logs_since(Some(next_seq), 200);
        next_seq = log_snap.next_seq;
        for entry in log_snap.lines {
            println!("[{:?}] {}", entry.stream, entry.line);
        }

        let snap = manager.snapshot();
        match &snap.status {
            EngineStatus::Running { pid, endpoint } if !announced_running => {
                announced_running = true;
                println!(
                    "Engine ready at {endpoint} (PID: {}). Press Ctrl+C to stop.",
                    pid.map_or_else(|| "unknown".to_owned(), |p| p.to_string())
                );
            }
            EngineStatus::Stopped => {
                if let Some(note) = &snap.last_note {
                    println!("Engine stopped: {note}");
                }
                break;
            }
            EngineStatus::Failed { reason } => {
                eprintln!("Engine failed: {reason}");
                exit_code = ExitCode::FAILURE;
                break;
            }
            _ => {}
        }

        if ctrl_c_pressed.load(Ordering::SeqCst) {
            println!("Stopping engine...");
            let _ = manager.stop();
            break;
        }

        std::thread::sleep(Duration::from_millis(200));
    }

    let final_logs = manager.logs_since(Some(next_seq), 200);
    for entry in final_logs.lines {
        println!("[{:?}] {}", entry.stream, entry.line);
    }

    exit_code
}
