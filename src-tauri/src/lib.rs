//! Tauri desktop application entry point and IPC commands for SpeedIA.

pub mod tray;
pub mod web_panel;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use speedia_core::catalog::ParamCatalog;
use speedia_core::engine_config::{
    CommandBuildResult, EngineConfig, OmittedFlagWarning, SupportedFlags, build_command,
    format_command_line,
};
use speedia_core::gguf::{ModelInfo, read_model_info};
use speedia_core::hardware::HardwareFingerprint;
use speedia_core::models::{
    MAX_MODEL_FOLDERS, MAX_MODEL_PATH_LEN, MAX_SCAN_CACHE_BYTES, ModelScanCacheStore,
    ModelScanOptions, ModelScanResult, is_symlink_or_junction, scan_model_folders,
    validate_local_scan_path,
};
use speedia_core::planner::{
    KvCacheType, MemoryPlan, ModelSizeRecommendation, PlanRequest, estimate_fit_by_file_size,
    plan_memory, recommend_model_size,
};
use speedia_core::profile::{
    BUILTIN_PROFILE_LIGHTWEIGHT_ID, MAX_PROFILE_STORE_BYTES, PROFILE_SCHEMA_V1, Profile,
    ProfileStore, ResolvedProfile, builtin_goal_for_id, builtin_id_for_goal, is_valid_profile_id,
};
use speedia_core::restore::{
    ProcessPriority, SafetyWarning, SafetyWarningCode, SystemTuningOptions, now_unix_ms,
};
use speedia_core::tuner::{
    BenchCacheKey, BenchCacheStore, DEFAULT_TIME_BUDGET_SECS, MAX_BENCH_CACHE_BYTES,
    MAX_TIME_BUDGET_SECS, MIN_TIME_BUDGET_SECS, TunerCheckpoint, TunerOptions, TunerOutcome,
    TunerProgressEvent, TunerReport,
};
use speedia_core::{
    APP_NAME, APP_VERSION, CoreError, OptimizationGoal, format_newer_schema_notice,
    is_newer_schema_file,
};
use speedia_engine::{
    AutoRestartConfig, BenchBinaryProbe, BenchCacheIdentity, BenchCacheQuery,
    BuiltinProfileResolutionRequest, DEFAULT_HOST, DEFAULT_OLLAMA_PORT, DiscoveredEngine,
    EngineError, EngineKind, EngineManager, EngineProbeResult, EngineRuntimeSnapshot,
    EngineSettings, EngineStatus, InstalledEngineEntry, LifecycleOptions, LogSnapshot,
    MAX_ENGINE_SETTINGS_BYTES, OllamaModelInfo, PartialCacheNotice, ReleaseAssetOption,
    ReleaseCatalog, SpeediaPaths, TargetArch, TargetOs, TelemetrySampler, TelemetrySnapshot,
    accept_installed_engine, build_ollama_env, discover_engines, discover_llama_binary,
    discover_llama_binary_for_paths, discover_local_ollama_models, discover_ollama_binary,
    download_and_install_asset, fetch_llama_release_catalog, fetch_ollama_models,
    find_cached_tuner_report_for_paths, is_engine_status_active, load_settings_or_quarantine,
    ollama_exe_name, probe_engine_devices, probe_engine_devices_for_paths,
    probe_llama_bench_approved, probe_ollama_version, resolve_active_server_binary,
    resolve_approved_bench_binary, resolve_builtin_profiles_with_cache, resolve_ollama_binary,
    resolve_server_binary, run_autotune_with_engine_and_io_lock, save_hw_profile, save_settings,
    server_exe_name, validate_asset_name, validate_local_path, validate_ollama_model_name,
    validate_release_tag,
};
use speedia_platform::{
    Platform, RecoveryReport, SystemGuard, SystemSafetySnapshot, current_platform,
    detect_hardware as platform_detect_hardware,
};
use tauri::{Emitter, Manager};
use tauri_plugin_dialog::DialogExt;

use crate::tray::{TrayController, TrayLanguage, TrayProfileEntry, TrayTelemetrySummary};
use crate::web_panel::WebPanelController;
use crate::web_panel::dto::WebPanelStatusSnapshot;

#[derive(Clone)]
struct CachedBenchProbe {
    path: PathBuf,
    file_len: u64,
    modified: Option<std::time::SystemTime>,
    result: BenchBinaryProbe,
}

#[derive(Clone)]
struct CachedOllamaProbe {
    path: PathBuf,
    file_len: u64,
    modified: Option<std::time::SystemTime>,
    version: Option<String>,
}

/// Shared engine lifecycle and system-safety state managed by Tauri.
#[derive(Clone)]
pub struct AppEngineState {
    pub paths: SpeediaPaths,
    pub platform: Arc<dyn Platform>,
    pub system_guard: Arc<SystemGuard>,
    pub manager: Arc<EngineManager>,
    pub telemetry: Arc<TelemetrySampler>,
    pub web_panel: Arc<WebPanelController>,
    pub exiting: Arc<AtomicBool>,
    pub tray: Arc<Mutex<Option<TrayController>>>,
    pub ui_language: Arc<Mutex<TrayLanguage>>,
    pub tuner: Arc<TunerController>,
    pub cached_release_catalog: Arc<Mutex<Option<ReleaseCatalog>>>,
    pub download_lock: Arc<Mutex<()>>,
    pub engine_lifecycle_coord: Arc<Mutex<()>>,
    pub settings_io_lock: Arc<Mutex<()>>,
    pub profiles_io_lock: Arc<Mutex<()>>,
    pub bench_io_lock: Arc<Mutex<()>>,
    pub models_io_lock: Arc<Mutex<()>>,
    pub scan_cancel: Arc<Mutex<Option<Arc<AtomicBool>>>>,
    pub quarantine_notices: Arc<Mutex<Vec<String>>>,
    pub app_handle: Arc<Mutex<Option<tauri::AppHandle>>>,
    bench_probe_cache: Arc<Mutex<Option<CachedBenchProbe>>>,
    ollama_probe_cache: Arc<Mutex<Option<CachedOllamaProbe>>>,
    in_memory_settings: Arc<Mutex<Option<EngineSettings>>>,
    in_memory_profiles: Arc<Mutex<Option<ProfileStore>>>,
    in_memory_bench_cache: Arc<Mutex<Option<BenchCacheStore>>>,
    in_memory_scan_cache: Arc<Mutex<Option<ModelScanCacheStore>>>,
}

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl AppEngineState {
    /// Creates an [`AppEngineState`] with a custom [`Platform`] (used for tests and standalone callers).
    pub fn with_platform(paths: SpeediaPaths, platform: Arc<dyn Platform>) -> Self {
        let dir_warnings = match paths.ensure_dirs_with_warnings() {
            Ok(warnings) => warnings,
            Err(err) => {
                tracing::warn!("Failed to prepare SpeedIA data directories: {err}");
                vec![err.to_string()]
            }
        };
        Self::with_platform_and_dir_warnings(paths, platform, dir_warnings)
    }

    /// Creates an [`AppEngineState`] using directory warnings already collected once during startup.
    pub fn with_platform_and_dir_warnings(
        paths: SpeediaPaths,
        platform: Arc<dyn Platform>,
        dir_warnings: Vec<String>,
    ) -> Self {
        let settings_is_newer = is_newer_schema_file(
            &paths.engine_settings_path(),
            MAX_ENGINE_SETTINGS_BYTES,
            "engine_settings",
            1,
        );
        let (settings, settings_warning) = load_settings_or_quarantine(&paths);
        let initial_in_memory_settings = if settings_is_newer {
            Some(settings.clone())
        } else {
            None
        };
        let system_guard = Arc::new(SystemGuard::new(
            paths.restore_journal_path(),
            Arc::clone(&platform),
            settings.system_dry_run,
        ));
        for message in dir_warnings {
            tracing::warn!("{message}");
            system_guard.record_runtime_warning(SafetyWarning {
                code: SafetyWarningCode::DirectoryPermissionsFailed,
                message,
            });
        }
        system_guard.set_preferences(
            settings.switch_power_plan,
            settings.switch_power_plan_on_battery,
            settings.process_priority,
            settings.system_dry_run,
        );
        let manager = Arc::new(EngineManager::with_system_guard(
            paths.clone(),
            Arc::clone(&system_guard),
        ));
        let telemetry = Arc::new(TelemetrySampler::new(
            Arc::clone(&manager),
            Arc::clone(&platform),
        ));
        let web_panel = Arc::new(WebPanelController::new());
        web_panel.set_initial_preferences(settings.web_panel_enabled, settings.web_panel_port);
        Self {
            paths,
            platform,
            system_guard,
            manager,
            telemetry,
            web_panel,
            exiting: Arc::new(AtomicBool::new(false)),
            tray: Arc::new(Mutex::new(None)),
            ui_language: Arc::new(Mutex::new(TrayLanguage::En)),
            tuner: Arc::new(TunerController::new()),
            cached_release_catalog: Arc::new(Mutex::new(None)),
            download_lock: Arc::new(Mutex::new(())),
            engine_lifecycle_coord: Arc::new(Mutex::new(())),
            settings_io_lock: Arc::new(Mutex::new(())),
            profiles_io_lock: Arc::new(Mutex::new(())),
            bench_io_lock: Arc::new(Mutex::new(())),
            models_io_lock: Arc::new(Mutex::new(())),
            scan_cancel: Arc::new(Mutex::new(None)),
            quarantine_notices: Arc::new(Mutex::new(settings_warning.into_iter().collect())),
            app_handle: Arc::new(Mutex::new(None)),
            bench_probe_cache: Arc::new(Mutex::new(None)),
            ollama_probe_cache: Arc::new(Mutex::new(None)),
            in_memory_settings: Arc::new(Mutex::new(initial_in_memory_settings)),
            in_memory_profiles: Arc::new(Mutex::new(None)),
            in_memory_bench_cache: Arc::new(Mutex::new(None)),
            in_memory_scan_cache: Arc::new(Mutex::new(None)),
        }
    }

    fn record_quarantine_notice(&self, notice: String) {
        let updated = {
            let mut guard = lock_unpoisoned(&self.quarantine_notices);
            if !guard.contains(&notice) && guard.len() < 16 {
                guard.push(notice);
            }
            guard.clone()
        };
        if let Some(handle) = lock_unpoisoned(&self.app_handle).as_ref() {
            let _ = handle.emit("state://quarantined", updated);
        }
    }

    fn quarantine_notices(&self) -> Vec<String> {
        lock_unpoisoned(&self.quarantine_notices).clone()
    }

    fn dismiss_quarantine_notices(&self) {
        lock_unpoisoned(&self.quarantine_notices).clear();
        if let Some(handle) = lock_unpoisoned(&self.app_handle).as_ref() {
            let _ = handle.emit("state://quarantined", Vec::<String>::new());
        }
    }

    pub(crate) fn load_settings_synchronized(&self) -> EngineSettings {
        let _guard = lock_unpoisoned(&self.settings_io_lock);
        self.load_settings_checked()
    }

    pub(crate) fn load_settings_checked(&self) -> EngineSettings {
        if let Some(mem) = lock_unpoisoned(&self.in_memory_settings).clone() {
            return mem;
        }
        let is_newer = is_newer_schema_file(
            &self.paths.engine_settings_path(),
            MAX_ENGINE_SETTINGS_BYTES,
            "engine_settings",
            1,
        );
        let (settings, warning) = load_settings_or_quarantine(&self.paths);
        if is_newer {
            *lock_unpoisoned(&self.in_memory_settings) = Some(settings.clone());
        }
        if let Some(msg) = warning {
            self.record_quarantine_notice(msg);
        }
        settings
    }

    fn save_settings_checked(&self, settings: &EngineSettings) -> Result<(), String> {
        settings.validate().map_err(|err| err.to_string())?;
        match save_settings(&self.paths, settings) {
            Ok(()) => {
                *lock_unpoisoned(&self.in_memory_settings) = None;
                self.web_panel.refresh_redaction_roots(settings);
                Ok(())
            }
            Err(EngineError::NewerSchema {
                file_name,
                expected,
                found,
            }) => {
                *lock_unpoisoned(&self.in_memory_settings) = Some(settings.clone());
                self.web_panel.refresh_redaction_roots(settings);
                self.record_quarantine_notice(format_newer_schema_notice(
                    &file_name, &found, &expected,
                ));
                Ok(())
            }
            Err(err) => Err(err.to_string()),
        }
    }

    pub(crate) fn load_profiles_synchronized(&self) -> ProfileStore {
        let _guard = lock_unpoisoned(&self.profiles_io_lock);
        self.load_profiles_checked()
    }

    pub(crate) fn load_profiles_checked(&self) -> ProfileStore {
        if let Some(mem) = lock_unpoisoned(&self.in_memory_profiles).clone() {
            return mem;
        }
        let is_newer = is_newer_schema_file(
            &self.paths.profiles_path(),
            MAX_PROFILE_STORE_BYTES,
            "profile_store",
            1,
        );
        let (store, warning) = ProfileStore::load_or_quarantine(&self.paths.profiles_path());
        if is_newer {
            *lock_unpoisoned(&self.in_memory_profiles) = Some(store.clone());
        }
        if let Some((_, msg)) = warning {
            tracing::warn!("{msg}");
            self.record_quarantine_notice(msg);
        }
        store
    }

    fn save_profiles_checked(&self, store: &ProfileStore) -> Result<(), String> {
        store.validate().map_err(|err| err.to_string())?;
        match store.save_to_path(&self.paths.profiles_path()) {
            Ok(()) => {
                *lock_unpoisoned(&self.in_memory_profiles) = None;
                Ok(())
            }
            Err(CoreError::NewerSchema {
                file_name,
                expected,
                found,
            }) => {
                *lock_unpoisoned(&self.in_memory_profiles) = Some(store.clone());
                self.record_quarantine_notice(format_newer_schema_notice(
                    &file_name, &found, &expected,
                ));
                Ok(())
            }
            Err(err) => Err(err.to_string()),
        }
    }

    fn load_bench_cache_checked(&self) -> BenchCacheStore {
        if let Some(mem) = lock_unpoisoned(&self.in_memory_bench_cache).clone() {
            return mem;
        }
        let is_newer = is_newer_schema_file(
            &self.paths.bench_cache_path(),
            MAX_BENCH_CACHE_BYTES,
            "bench_cache",
            2,
        );
        let (store, warning) = BenchCacheStore::load_or_quarantine(&self.paths.bench_cache_path());
        if is_newer {
            *lock_unpoisoned(&self.in_memory_bench_cache) = Some(store.clone());
        }
        if let Some(msg) = warning {
            tracing::warn!("{msg}");
            self.record_quarantine_notice(msg);
        }
        store
    }

    fn save_bench_cache_checked(&self, store: &BenchCacheStore) -> Result<(), String> {
        store.validate().map_err(|err| err.to_string())?;
        match store.save_to_path(&self.paths.bench_cache_path()) {
            Ok(()) => {
                *lock_unpoisoned(&self.in_memory_bench_cache) = None;
                Ok(())
            }
            Err(CoreError::NewerSchema {
                file_name,
                expected,
                found,
            }) => {
                *lock_unpoisoned(&self.in_memory_bench_cache) = Some(store.clone());
                self.record_quarantine_notice(format_newer_schema_notice(
                    &file_name, &found, &expected,
                ));
                Ok(())
            }
            Err(err) => Err(err.to_string()),
        }
    }

    fn load_checkpoint_checked(&self) -> Option<TunerCheckpoint> {
        let (cp, warning) =
            TunerCheckpoint::load_or_quarantine(&self.paths.tuner_checkpoint_path());
        if let Some(msg) = warning {
            tracing::warn!("{msg}");
            self.record_quarantine_notice(msg);
        }
        cp
    }

    fn load_model_scan_cache_checked(&self) -> ModelScanCacheStore {
        if let Some(mem) = lock_unpoisoned(&self.in_memory_scan_cache).clone() {
            return mem;
        }
        let is_newer = is_newer_schema_file(
            &self.paths.model_scan_cache_path(),
            MAX_SCAN_CACHE_BYTES,
            "model_scan_cache",
            1,
        );
        let (store, warning) =
            ModelScanCacheStore::load_or_quarantine(&self.paths.model_scan_cache_path());
        if is_newer {
            *lock_unpoisoned(&self.in_memory_scan_cache) = Some(store.clone());
        }
        if let Some(msg) = warning {
            tracing::warn!("{msg}");
            self.record_quarantine_notice(msg);
        }
        store
    }

    fn save_model_scan_cache_checked(&self, store: &ModelScanCacheStore) -> Result<(), String> {
        store.validate().map_err(|err| err.to_string())?;
        match store.save_to_path(&self.paths.model_scan_cache_path()) {
            Ok(()) => {
                *lock_unpoisoned(&self.in_memory_scan_cache) = None;
                Ok(())
            }
            Err(CoreError::NewerSchema {
                file_name,
                expected,
                found,
            }) => {
                *lock_unpoisoned(&self.in_memory_scan_cache) = Some(store.clone());
                self.record_quarantine_notice(format_newer_schema_notice(
                    &file_name, &found, &expected,
                ));
                Ok(())
            }
            Err(err) => Err(err.to_string()),
        }
    }

    /// Probes and caches `llama-bench` metadata keyed by path, file size, and modification time.
    fn probe_bench_cached(
        &self,
        explicit_server_or_bench: Option<&Path>,
    ) -> Option<BenchBinaryProbe> {
        let approved = resolve_approved_bench_binary(&self.paths, explicit_server_or_bench).ok()?;
        let meta = std::fs::metadata(approved.as_path()).ok()?;
        let file_len = meta.len();
        let modified = meta.modified().ok();

        {
            let guard = lock_unpoisoned(&self.bench_probe_cache);
            if let Some(cached) = guard.as_ref()
                && cached.path == approved.as_path()
                && cached.file_len == file_len
                && cached.modified == modified
            {
                return Some(cached.result.clone());
            }
        }

        let probed = probe_llama_bench_approved(&approved).ok()?;
        {
            let mut guard = lock_unpoisoned(&self.bench_probe_cache);
            *guard = Some(CachedBenchProbe {
                path: approved.into_path_buf(),
                file_len,
                modified,
                result: probed.clone(),
            });
        }
        Some(probed)
    }

    /// Probes and caches `ollama --version` keyed by `(path, file_len, modified)` (H5-06).
    fn probe_ollama_version_cached(&self, binary_path: &Path) -> Option<String> {
        self.probe_ollama_version_cached_with_fn(binary_path, |bin| {
            probe_ollama_version(bin).ok().flatten()
        })
    }

    fn probe_ollama_version_cached_with_fn<F>(
        &self,
        binary_path: &Path,
        probe_fn: F,
    ) -> Option<String>
    where
        F: FnOnce(&Path) -> Option<String>,
    {
        let meta = std::fs::metadata(binary_path).ok()?;
        let file_len = meta.len();
        let modified = meta.modified().ok();
        {
            let guard = lock_unpoisoned(&self.ollama_probe_cache);
            if let Some(cached) = guard.as_ref()
                && cached.path == binary_path
                && cached.file_len == file_len
                && cached.modified == modified
            {
                return cached.version.clone();
            }
        }
        let version = probe_fn(binary_path)?;
        {
            let mut guard = lock_unpoisoned(&self.ollama_probe_cache);
            *guard = Some(CachedOllamaProbe {
                path: binary_path.to_path_buf(),
                file_len,
                modified,
                version: Some(version.clone()),
            });
        }
        Some(version)
    }

    /// Resolves `(engine_version, engine_backends)` matching `run_autotune_with_engine`, preferring
    /// `llama-bench` probe metadata and falling back to `llama-server` when no bench binary exists.
    fn resolve_bench_cache_identity(
        &self,
        explicit_server_or_bench: Option<&Path>,
        server_probe: Option<&EngineProbeResult>,
    ) -> BenchCacheIdentity {
        let bench_probe = self.probe_bench_cached(explicit_server_or_bench);
        BenchCacheIdentity::from_probes(bench_probe.as_ref(), server_probe)
    }
}

/// Lifecycle state of the background Stage 5 autotuner session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TunerStateKind {
    Idle,
    Running,
    Completed,
    Cancelled,
    Failed,
}

/// User options passed when invoking `start_autotune`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct TunerStartOptions {
    pub time_budget_secs: Option<u64>,
    pub time_budget_explicit: Option<bool>,
    pub allow_kv_quality_loss: Option<bool>,
    pub force_rerun: Option<bool>,
    pub resume: Option<bool>,
    pub extended_thermal_test: Option<bool>,
}

/// Subset of saved checkpoint options exposed to the UI so Resume reflects and locks them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TunerCheckpointOptions {
    pub goal: OptimizationGoal,
    pub time_budget_secs: u64,
    pub allow_kv_quality_loss: bool,
    pub extended_thermal_test: bool,
}

/// Summary of an interrupted checkpoint on disk for UI resume prompts.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TunerCheckpointSummary {
    pub model_path: String,
    pub completed_trials: u32,
    pub elapsed_secs: u64,
    pub best_tg_tps: Option<f64>,
    pub best_pp_tps: Option<f64>,
    pub compatible: bool,
    pub options: TunerCheckpointOptions,
}

fn summarize_tuner_checkpoint(cp: &TunerCheckpoint, compatible: bool) -> TunerCheckpointSummary {
    TunerCheckpointSummary {
        model_path: cp.model_path.clone(),
        completed_trials: u32::try_from(cp.completed_trials.len()).unwrap_or(0),
        elapsed_secs: cp.elapsed_ms / 1000,
        best_tg_tps: cp
            .current_best_measurement
            .as_ref()
            .map(|m| m.tg_tokens_per_sec),
        best_pp_tps: cp
            .current_best_measurement
            .as_ref()
            .map(|m| m.pp_tokens_per_sec),
        compatible,
        options: TunerCheckpointOptions {
            goal: cp.options.goal,
            time_budget_secs: cp.options.time_budget_secs,
            allow_kv_quality_loss: cp.options.allow_kv_quality_loss,
            extended_thermal_test: cp.options.extended_thermal_test,
        },
    }
}

fn paths_refer_to_same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    matches!(
        (std::fs::canonicalize(a), std::fs::canonicalize(b)),
        (Ok(ca), Ok(cb)) if ca == cb
    )
}

fn checkpoint_matches_runtime_env(
    cp: &TunerCheckpoint,
    base_key: &BenchCacheKey,
    bench_binary_path: Option<&Path>,
) -> bool {
    let Some(bench_bin) = bench_binary_path else {
        return false;
    };
    if !paths_refer_to_same_file(Path::new(&cp.binary_path), bench_bin) {
        return false;
    }
    let mut cp_key = base_key.clone();
    cp_key.allow_kv_quality_loss = cp.options.allow_kv_quality_loss;
    cp.cache_key.matches_environment(&cp_key)
}

/// Complete autotuner state snapshot returned by IPC commands and emitted on updates.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TunerRuntimeSnapshot {
    pub state: TunerStateKind,
    pub model_path: Option<String>,
    pub goal: Option<OptimizationGoal>,
    pub progress: Option<TunerProgressEvent>,
    pub report: Option<TunerReport>,
    pub cached_report_available: bool,
    pub checkpoint: Option<TunerCheckpointSummary>,
    pub error: Option<String>,
}

impl Default for TunerRuntimeSnapshot {
    fn default() -> Self {
        Self {
            state: TunerStateKind::Idle,
            model_path: None,
            goal: None,
            progress: None,
            report: None,
            cached_report_available: false,
            checkpoint: None,
            error: None,
        }
    }
}

/// Thread-safe coordinator guarding the single active autotuning run and its cancel signal.
pub struct TunerController {
    snapshot: Mutex<TunerRuntimeSnapshot>,
    cancel_flag: Mutex<Option<Arc<AtomicBool>>>,
    completion: Arc<(Mutex<bool>, Condvar)>,
    worker_handle: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Default for TunerController {
    fn default() -> Self {
        Self::new()
    }
}

impl TunerController {
    pub fn new() -> Self {
        Self {
            snapshot: Mutex::new(TunerRuntimeSnapshot::default()),
            cancel_flag: Mutex::new(None),
            completion: Arc::new((Mutex::new(true), Condvar::new())),
            worker_handle: Mutex::new(None),
        }
    }

    pub fn snapshot(&self) -> TunerRuntimeSnapshot {
        lock_unpoisoned(&self.snapshot).clone()
    }

    pub fn is_running(&self) -> bool {
        lock_unpoisoned(&self.snapshot).state == TunerStateKind::Running
    }

    pub fn cancel(&self) {
        if let Some(flag) = lock_unpoisoned(&self.cancel_flag).as_ref() {
            flag.store(true, Ordering::SeqCst);
        }
    }

    fn mark_worker_started(&self) {
        let (done_lock, _) = &*self.completion;
        *lock_unpoisoned(done_lock) = false;
    }

    fn mark_worker_finished(&self) {
        let (done_lock, cvar) = &*self.completion;
        *lock_unpoisoned(done_lock) = true;
        cvar.notify_all();
    }

    fn store_worker_handle(&self, handle: std::thread::JoinHandle<()>) {
        let prev = lock_unpoisoned(&self.worker_handle).replace(handle);
        if let Some(old) = prev
            && old.is_finished()
        {
            let _ = old.join();
        }
    }

    /// Waits up to `timeout` for any running autotuner thread to finish (e.g., after `cancel()`)
    /// so it can terminate `llama-bench` and persist `tuner_checkpoint.json` cleanly before exit.
    pub fn join_with_timeout(&self, timeout: Duration) {
        let (done_lock, cvar) = &*self.completion;
        let deadline = Instant::now() + timeout;
        let mut done = lock_unpoisoned(done_lock);
        while !*done {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            if remaining.is_zero() {
                break;
            }
            let (guard, wait_res) = cvar
                .wait_timeout(done, remaining)
                .unwrap_or_else(|e| e.into_inner());
            done = guard;
            if wait_res.timed_out() {
                break;
            }
        }
        let finished = *done;
        drop(done);

        if finished {
            let handle = lock_unpoisoned(&self.worker_handle).take();
            if let Some(h) = handle {
                let _ = h.join();
            }
        }
    }
}

/// RAII guard ensuring an unwinding panic inside the autotune worker thread never leaves
/// [`TunerController`] permanently stuck in [`TunerStateKind::Running`].
struct TunerRunGuard {
    tuner: Arc<TunerController>,
    web_panel: Arc<WebPanelController>,
    manager: Arc<EngineManager>,
    app_handle: Option<tauri::AppHandle>,
    model_path: Option<String>,
    goal: Option<OptimizationGoal>,
    disarmed: bool,
}

impl TunerRunGuard {
    fn new(
        tuner: Arc<TunerController>,
        web_panel: Arc<WebPanelController>,
        manager: Arc<EngineManager>,
        app_handle: Option<tauri::AppHandle>,
        model_path: Option<String>,
        goal: Option<OptimizationGoal>,
    ) -> Self {
        Self {
            tuner,
            web_panel,
            manager,
            app_handle,
            model_path,
            goal,
            disarmed: false,
        }
    }

    fn disarm(&mut self) {
        self.disarmed = true;
    }
}

impl Drop for TunerRunGuard {
    fn drop(&mut self) {
        if !self.disarmed {
            *lock_unpoisoned(&self.tuner.cancel_flag) = None;
            let failed = {
                let mut snap = lock_unpoisoned(&self.tuner.snapshot);
                if snap.state == TunerStateKind::Running {
                    *snap = TunerRuntimeSnapshot {
                        state: TunerStateKind::Failed,
                        model_path: self.model_path.clone(),
                        goal: self.goal,
                        progress: snap.progress.clone(),
                        report: None,
                        cached_report_available: false,
                        checkpoint: None,
                        error: Some(
                            "Optimization worker terminated unexpectedly; you can retry or resume."
                                .to_owned(),
                        ),
                    };
                    Some(snap.clone())
                } else {
                    None
                }
            };
            if let (Some(app), Some(snap)) = (&self.app_handle, failed) {
                let _ = app.emit("tuner://finished", &snap);
            }
            self.web_panel
                .broadcast_engine_status(&self.manager.snapshot());
        }
        self.tuner.mark_worker_finished();
    }
}

/// Basic runtime metadata returned to the frontend UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AppInfo {
    pub name: String,
    pub version: String,
    pub platform: String,
    pub platform_supported: bool,
}

/// Combined hardware, model metadata, and memory plan returned to the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlanModelResponse {
    pub hardware: HardwareFingerprint,
    pub model: ModelInfo,
    pub plan: MemoryPlan,
}

/// Discovery and local-model status for the optional Ollama engine backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OllamaDiscoveryInfo {
    pub installed: bool,
    pub binary_path: Option<PathBuf>,
    pub version: Option<String>,
    pub models: Vec<OllamaModelInfo>,
    pub port: u16,
    pub selected_model: Option<String>,
    pub server_running: bool,
}

/// Discovered engines and persisted engine preferences returned to the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EngineListResponse {
    pub engines: Vec<DiscoveredEngine>,
    pub settings: EngineSettings,
    pub ollama: OllamaDiscoveryInfo,
}

/// Command preview payload pairing raw arguments with the canonical formatted command line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CommandPreviewResponse {
    pub args: Vec<String>,
    pub command_line: String,
    pub omitted_flags: Vec<OmittedFlagWarning>,
    #[serde(default)]
    pub env_vars: Vec<(String, String)>,
}

impl From<CommandBuildResult> for CommandPreviewResponse {
    fn from(built: CommandBuildResult) -> Self {
        let command_line = format_command_line(&built.args);
        Self {
            args: built.args,
            command_line,
            omitted_flags: built.omitted_flags,
            env_vars: Vec::new(),
        }
    }
}

/// Resolved built-in + custom profiles paired with host hardware and probed engine flags.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProfileCatalogResponse {
    pub active_profile_id: String,
    pub profiles: Vec<ResolvedProfile>,
    pub hardware: HardwareFingerprint,
    pub model: Option<ModelInfo>,
    pub supported_flags: Option<SupportedFlags>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub partial_cache: Option<PartialCacheNotice>,
}

/// Event emitted when the active profile changes (from UI or system tray).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProfileChangedEvent {
    pub active_profile_id: String,
    pub restarted: bool,
}

/// Builds the current [`AppInfo`] snapshot from core constants and platform state.
pub fn build_app_info() -> AppInfo {
    let platform = current_platform();
    AppInfo {
        name: APP_NAME.to_owned(),
        version: APP_VERSION.to_owned(),
        platform: platform.name().to_owned(),
        platform_supported: platform.is_supported(),
    }
}

/// Detects host hardware and optionally enriches GPU data from a discovered `llama.cpp` binary.
pub fn collect_hardware_fingerprint() -> HardwareFingerprint {
    let platform = current_platform();
    let engine_devices =
        discover_llama_binary(None).and_then(|bin| probe_engine_devices(&bin).ok());
    platform_detect_hardware(platform.as_ref(), engine_devices.as_deref())
}

const MAX_ENGINE_LOGS_LIMIT: usize = 2_000;

fn validate_ipc_profile_id(profile_id: &str) -> Result<(), String> {
    if !is_valid_profile_id(profile_id) {
        return Err(
            "Invalid profile_id: must contain only [A-Za-z0-9:_-] (max 80 chars).".to_owned(),
        );
    }
    Ok(())
}

fn resolve_tuner_budget_secs(raw: Option<u64>) -> Result<u64, String> {
    let secs = raw.unwrap_or(DEFAULT_TIME_BUDGET_SECS);
    if !(MIN_TIME_BUDGET_SECS..=MAX_TIME_BUDGET_SECS).contains(&secs) {
        return Err(format!(
            "time_budget_secs must be within {MIN_TIME_BUDGET_SECS}..={MAX_TIME_BUDGET_SECS}, got {secs}."
        ));
    }
    Ok(secs)
}

pub(crate) fn validate_ipc_local_path(path: &Path, label: &str) -> Result<(), String> {
    validate_local_path(path).map_err(|err| format!("Invalid {label}: {err}"))
}

fn validate_optional_model_path(model_path: Option<&str>) -> Result<Option<PathBuf>, String> {
    let Some(trimmed) = model_path.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let path = PathBuf::from(trimmed);
    validate_ipc_local_path(&path, "model_path")?;
    Ok(Some(path))
}

fn has_json_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
}

fn canonicalize_with_existing_ancestor(path: &Path) -> PathBuf {
    let mut existing = path.to_path_buf();
    let mut remainder = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            break;
        };
        remainder.push(name.to_os_string());
        if !existing.pop() {
            break;
        }
    }
    let mut resolved = std::fs::canonicalize(&existing).unwrap_or(existing);
    for seg in remainder.into_iter().rev() {
        resolved.push(seg);
    }
    resolved
}

fn validate_profile_export_path(paths: &SpeediaPaths, dest: &Path) -> Result<(), String> {
    validate_ipc_local_path(dest, "export destination")?;
    if dest
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(
            "Profile export destination must not contain parent directory traversal ('..')."
                .to_owned(),
        );
    }
    if !has_json_extension(dest) {
        return Err("Profile export destination must have a .json extension.".to_owned());
    }
    let dest_norm = canonicalize_with_existing_ancestor(dest);
    for internal_dir in [
        &paths.config_dir,
        &paths.cache_dir,
        &paths.logs_dir,
        &paths.engines_dir,
    ] {
        let dir_norm = canonicalize_with_existing_ancestor(internal_dir);
        if dest_norm == dir_norm || dest_norm.starts_with(&dir_norm) {
            return Err(
                "Refusing to export a profile into SpeedIA's internal data directories.".to_owned(),
            );
        }
    }
    Ok(())
}

fn safe_export_file_name(profile_id: &str) -> String {
    let sanitized: String = profile_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let collapsed = sanitized
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let stem = if collapsed.is_empty() {
        "speedia-profile".to_owned()
    } else {
        collapsed.chars().take(64).collect()
    };
    format!("{stem}.json")
}

/// Parses a GGUF file and computes its memory fit plan against the current host hardware.
pub fn plan_model_for_path(
    model_path: &Path,
    target_ctx: Option<u32>,
    kv_cache_type: Option<KvCacheType>,
) -> Result<PlanModelResponse, String> {
    validate_ipc_local_path(model_path, "model_path")?;
    let model = read_model_info(model_path).map_err(|err| err.to_string())?;
    let hardware = collect_hardware_fingerprint();
    let request = PlanRequest {
        target_ctx,
        kv_cache_type: kv_cache_type.unwrap_or_default(),
        goal: None,
    };
    let plan = plan_memory(&hardware, &model, &request);
    Ok(PlanModelResponse {
        hardware,
        model,
        plan,
    })
}

/// Previews the exact `llama-server` command for `config`, using probed flags if a binary exists.
pub fn preview_command_for_state(
    state: &AppEngineState,
    binary_path: Option<&Path>,
    config: &EngineConfig,
) -> Result<CommandPreviewResponse, String> {
    preview_command_with_manager(&state.paths, &state.manager, binary_path, config)
        .map(CommandPreviewResponse::from)
}

fn preview_command_with_manager(
    paths: &SpeediaPaths,
    manager: &EngineManager,
    binary_path: Option<&Path>,
    config: &EngineConfig,
) -> Result<CommandBuildResult, String> {
    let resolved = resolve_active_server_binary(paths, binary_path).ok();

    if let Some(bin) = resolved {
        manager
            .preview_command(&bin, config)
            .map_err(|err| err.to_string())
    } else {
        let fallback_bin = server_exe_name();
        build_command(fallback_bin, config, None).map_err(|err| err.to_string())
    }
}

fn collect_hardware_for_platform(
    platform: &dyn Platform,
    paths: &SpeediaPaths,
    binary_path: Option<&Path>,
) -> HardwareFingerprint {
    let bin = resolve_active_server_binary(paths, binary_path)
        .ok()
        .or_else(|| {
            discover_llama_binary_for_paths(paths, None)
                .map(speedia_engine::ApprovedEngineBinary::into_path_buf)
        });
    let engine_devices = bin.and_then(|p| probe_engine_devices_for_paths(paths, &p).ok());
    platform_detect_hardware(platform, engine_devices.as_deref())
}

fn tray_entries_from_store(store: &ProfileStore) -> Vec<TrayProfileEntry> {
    let mut entries = vec![
        TrayProfileEntry {
            id: speedia_core::profile::BUILTIN_PROFILE_FAST_ID.to_owned(),
            name: "Fast".to_owned(),
            builtin: true,
        },
        TrayProfileEntry {
            id: speedia_core::profile::BUILTIN_PROFILE_LONG_CONTEXT_ID.to_owned(),
            name: "Long Context".to_owned(),
            builtin: true,
        },
        TrayProfileEntry {
            id: speedia_core::profile::BUILTIN_PROFILE_LIGHTWEIGHT_ID.to_owned(),
            name: "Lightweight".to_owned(),
            builtin: true,
        },
    ];
    for custom in &store.custom_profiles {
        entries.push(TrayProfileEntry {
            id: custom.id.clone(),
            name: custom.name.clone(),
            builtin: false,
        });
    }
    entries
}

fn sync_tray_from_state(state: &AppEngineState, store: &ProfileStore) {
    if state.exiting.load(Ordering::SeqCst) {
        return;
    }
    let tray_opt = state.tray.lock().ok().and_then(|g| g.as_ref().cloned());
    if let Some(tray) = tray_opt {
        let status = state.manager.snapshot().status;
        let modified_plan = state.system_guard.active_modified_power_plan_name();
        let active_id = store.resolve_active_profile_id();
        let entries = tray_entries_from_store(store);
        tauri::async_runtime::spawn_blocking(move || {
            tray.sync_state(
                &status,
                Some(&active_id),
                Some(&entries),
                modified_plan.as_deref(),
            );
        });
    }
}

/// Builds the combined built-in + custom profile catalog for an optional model and binary path.
pub fn build_profile_catalog_for_state(
    state: &AppEngineState,
    model_path: Option<&Path>,
    binary_path: Option<&Path>,
) -> Result<ProfileCatalogResponse, String> {
    let store = state.load_profiles_checked();
    let settings = state.load_settings_checked();

    let model = match model_path {
        Some(p) if !p.as_os_str().is_empty() => {
            Some(read_model_info(p).map_err(|err| err.to_string())?)
        }
        _ => None,
    };

    let resolved_bin = resolve_active_server_binary(&state.paths, binary_path).ok();
    let probed = resolved_bin
        .as_deref()
        .and_then(|bin| state.manager.probe_cached(bin).ok());
    let supported_flags = probed.as_ref().map(|p| p.supported_flags.clone());
    let cache_identity = state
        .resolve_bench_cache_identity(resolved_bin.as_deref().or(binary_path), probed.as_ref());

    let hardware = collect_hardware_for_platform(
        state.platform.as_ref(),
        &state.paths,
        resolved_bin.as_deref(),
    );

    let builtin_resolution =
        resolve_builtin_profiles_with_cache(&BuiltinProfileResolutionRequest {
            paths: &state.paths,
            hardware: &hardware,
            model: model.as_ref(),
            supported_flags: supported_flags.as_ref(),
            cache_identity: &cache_identity,
            host: &settings.host,
            port: settings.port,
            allow_kv_quality_loss: false,
            bench_io_lock: Some(&state.bench_io_lock),
        });
    if let Some(msg) = builtin_resolution.cache_warning {
        tracing::warn!("{msg}");
        state.record_quarantine_notice(msg);
    }
    let partial_cache = builtin_resolution.partial_cache;
    let mut profiles = builtin_resolution.profiles;

    for custom in &store.custom_profiles {
        let plan = model.as_ref().map(|m| {
            plan_memory(
                &hardware,
                m,
                &PlanRequest {
                    target_ctx: custom.config.ctx_size,
                    kv_cache_type: custom.config.cache_type_k.unwrap_or_default(),
                    goal: Some(custom.goal),
                },
            )
        });
        profiles.push(ResolvedProfile {
            profile: custom.clone(),
            plan,
            notes: Vec::new(),
        });
    }

    Ok(ProfileCatalogResponse {
        active_profile_id: store.resolve_active_profile_id(),
        profiles,
        hardware,
        model,
        supported_flags,
        partial_cache,
    })
}

fn resolve_profile_launch_config(
    state: &AppEngineState,
    profile_id: &str,
    model_path: &Path,
    binary_path: &Path,
) -> Result<EngineConfig, String> {
    let store = state.load_profiles_checked();
    let settings = state.load_settings_checked();
    let canonical_id = if let Some(goal) = builtin_goal_for_id(profile_id) {
        builtin_id_for_goal(goal).to_owned()
    } else {
        profile_id.to_owned()
    };

    if let Some(goal) = builtin_goal_for_id(&canonical_id) {
        let model = read_model_info(model_path).map_err(|err| err.to_string())?;
        let probed = state.manager.probe_cached(binary_path).ok();
        let supported = probed.as_ref().map(|p| p.supported_flags.clone());
        let cache_identity = state.resolve_bench_cache_identity(Some(binary_path), probed.as_ref());
        let hardware =
            collect_hardware_for_platform(state.platform.as_ref(), &state.paths, Some(binary_path));
        let builtin_resolution =
            resolve_builtin_profiles_with_cache(&BuiltinProfileResolutionRequest {
                paths: &state.paths,
                hardware: &hardware,
                model: Some(&model),
                supported_flags: supported.as_ref(),
                cache_identity: &cache_identity,
                host: &settings.host,
                port: settings.port,
                allow_kv_quality_loss: false,
                bench_io_lock: Some(&state.bench_io_lock),
            });
        if let Some(msg) = builtin_resolution.cache_warning {
            tracing::warn!("{msg}");
            state.record_quarantine_notice(msg);
        }
        let found = builtin_resolution
            .profiles
            .into_iter()
            .find(|r| r.profile.goal == goal)
            .ok_or_else(|| "built-in profile could not be resolved".to_owned())?;
        return Ok(found
            .profile
            .config_for_model(&model_path.to_string_lossy()));
    }

    let custom = store
        .custom_profiles
        .iter()
        .find(|p| p.id == canonical_id)
        .ok_or_else(|| format!("profile '{profile_id}' not found"))?;
    Ok(custom.config_for_model(&model_path.to_string_lossy()))
}

pub(crate) fn lifecycle_options_from_settings(
    settings: &EngineSettings,
    guard: &SystemGuard,
) -> LifecycleOptions {
    LifecycleOptions {
        idle_timeout_secs: settings.idle_timeout_secs,
        auto_restart: AutoRestartConfig {
            enabled: settings.auto_restart,
            max_attempts: settings.max_restart_attempts,
            backoff_ms: 500,
        },
        startup_timeout_secs: 120,
        system_tuning: SystemTuningOptions {
            switch_power_plan: settings.switch_power_plan,
            switch_power_plan_on_battery: settings.switch_power_plan_on_battery,
            process_priority: settings.process_priority,
            dry_run: settings.system_dry_run || guard.is_dry_run(),
        },
        require_api_key: settings.require_api_key,
    }
}

/// Collects installation status, version, and local models for the Ollama backend.
pub fn build_ollama_discovery_info(
    settings: &EngineSettings,
    probe_live_api: bool,
) -> OllamaDiscoveryInfo {
    build_ollama_discovery_info_inner(settings, probe_live_api, None)
}

fn build_ollama_discovery_info_for_state(
    state: &AppEngineState,
    settings: &EngineSettings,
    probe_live_api: bool,
) -> OllamaDiscoveryInfo {
    build_ollama_discovery_info_inner(settings, probe_live_api, Some(state))
}

fn build_ollama_discovery_info_inner(
    settings: &EngineSettings,
    probe_live_api: bool,
    state: Option<&AppEngineState>,
) -> OllamaDiscoveryInfo {
    let port = if settings.ollama_port == 0 {
        DEFAULT_OLLAMA_PORT
    } else {
        settings.ollama_port
    };
    let binary_path = discover_ollama_binary(settings.ollama_binary_path.as_deref());
    let version = binary_path.as_deref().and_then(|bin| match state {
        Some(st) => st.probe_ollama_version_cached(bin),
        None => probe_ollama_version(bin).ok().flatten(),
    });
    let (server_running, models) = if probe_live_api {
        match fetch_ollama_models(DEFAULT_HOST, port, Duration::from_millis(600)) {
            Ok(live) => (true, live),
            Err(_) => (false, discover_local_ollama_models(None)),
        }
    } else {
        (false, discover_local_ollama_models(None))
    };
    OllamaDiscoveryInfo {
        installed: binary_path.is_some(),
        binary_path,
        version,
        models,
        port,
        selected_model: settings.ollama_model.clone(),
        server_running,
    }
}

fn populate_ollama_size_estimates(info: &mut OllamaDiscoveryInfo, hardware: &HardwareFingerprint) {
    for model in &mut info.models {
        model.size_fit_estimate = estimate_fit_by_file_size(hardware, model.size_bytes);
    }
}

fn build_engine_list_response(
    state: &AppEngineState,
    settings: EngineSettings,
    probe_live_ollama: bool,
) -> EngineListResponse {
    let engines = discover_engines(&state.paths, &settings);
    let mut ollama = build_ollama_discovery_info_for_state(state, &settings, probe_live_ollama);
    let hw = collect_hardware_for_platform(state.platform.as_ref(), &state.paths, None);
    populate_ollama_size_estimates(&mut ollama, &hw);
    EngineListResponse {
        engines,
        settings,
        ollama,
    }
}

/// Persists the preferred inference engine backend (`llama_cpp` or `ollama`).
pub fn set_engine_kind_for_state(
    state: &AppEngineState,
    kind: EngineKind,
) -> Result<EngineListResponse, String> {
    let settings = {
        let _guard = lock_unpoisoned(&state.settings_io_lock);
        let mut settings = state.load_settings_checked();
        settings.active_engine_kind = kind;
        state.save_settings_checked(&settings)?;
        settings
    };
    state
        .web_panel
        .broadcast_engine_status(&state.manager.snapshot());
    Ok(build_engine_list_response(
        state,
        settings,
        kind == EngineKind::Ollama,
    ))
}

/// Previews the exact `ollama serve` command and `OLLAMA_*` environment variables for `config`.
pub fn preview_ollama_command_for_state(
    state: &AppEngineState,
    config: &EngineConfig,
    model_name: Option<&str>,
    idle_timeout_secs: Option<u64>,
) -> Result<CommandPreviewResponse, String> {
    let settings = state.load_settings_checked();
    let binary = discover_ollama_binary(settings.ollama_binary_path.as_deref())
        .unwrap_or_else(|| PathBuf::from(ollama_exe_name()));
    let trimmed_model = model_name.map(str::trim).filter(|s| !s.is_empty());
    let built = build_ollama_env(
        &binary.to_string_lossy(),
        config,
        trimmed_model,
        idle_timeout_secs,
    )
    .map_err(|err| err.to_string())?;
    Ok(CommandPreviewResponse {
        args: built.args,
        command_line: built.command_line,
        omitted_flags: built.omitted_flags,
        env_vars: built.env_vars,
    })
}

fn resolve_profile_ollama_config(
    state: &AppEngineState,
    profile_id: &str,
    model_name: Option<&str>,
) -> Result<EngineConfig, String> {
    let store = state.load_profiles_checked();
    let settings = state.load_settings_checked();
    let port = if settings.ollama_port == 0 {
        DEFAULT_OLLAMA_PORT
    } else {
        settings.ollama_port
    };
    let canonical_id = if let Some(goal) = builtin_goal_for_id(profile_id) {
        builtin_id_for_goal(goal).to_owned()
    } else {
        profile_id.to_owned()
    };

    if let Some(goal) = builtin_goal_for_id(&canonical_id) {
        let hardware = collect_hardware_for_platform(state.platform.as_ref(), &state.paths, None);
        let suggested = speedia_core::heuristics::suggest_config(
            &hardware,
            None,
            goal,
            None,
            DEFAULT_HOST,
            port,
        );
        let mut cfg = suggested.config;
        cfg.model_path = model_name.unwrap_or_default().to_owned();
        cfg.host = DEFAULT_HOST.to_owned();
        cfg.port = port;
        return Ok(cfg);
    }

    let custom = store
        .custom_profiles
        .iter()
        .find(|p| p.id == canonical_id)
        .ok_or_else(|| format!("profile '{profile_id}' not found"))?;
    let mut cfg = custom.config_for_model(model_name.unwrap_or_default());
    cfg.host = DEFAULT_HOST.to_owned();
    cfg.port = port;
    Ok(cfg)
}

/// Returns `true` only when the last recorded engine binary matches the user's currently selected engine kind.
pub(crate) fn tray_should_restart_last_engine(
    snap: &EngineRuntimeSnapshot,
    preferred: EngineKind,
) -> bool {
    snap.binary_path.is_some() && snap.engine_kind == preferred
}

fn resolve_lightweight_priority_override(
    state: &AppEngineState,
    canonical: &str,
    model_path: &Path,
    bin: &Path,
) -> Option<ProcessPriority> {
    if canonical != BUILTIN_PROFILE_LIGHTWEIGHT_ID {
        return None;
    }
    let model_info = read_model_info(model_path).ok()?;
    let probed = state.manager.probe_cached(bin).ok();
    let cache_identity = state.resolve_bench_cache_identity(Some(bin), probed.as_ref());
    let hw = collect_hardware_for_platform(state.platform.as_ref(), &state.paths, Some(bin));
    let report = find_cached_tuner_report(state, &hw, &model_info, &cache_identity)?;
    let light = report
        .profiles
        .iter()
        .find(|p| p.profile.goal == OptimizationGoal::Lightweight)?;
    if light.recommended_priority == ProcessPriority::Normal {
        Some(ProcessPriority::Normal)
    } else {
        None
    }
}

/// Switches the active profile from the system tray menu, restarting an active engine if running.
pub fn switch_profile_from_tray(app_handle: &tauri::AppHandle<tauri::Wry>, profile_id: &str) {
    let state = app_handle.state::<AppEngineState>();
    let (store, canonical) = {
        let _guard = lock_unpoisoned(&state.profiles_io_lock);
        let mut store = state.load_profiles_checked();
        let canonical = if let Some(goal) = builtin_goal_for_id(profile_id) {
            builtin_id_for_goal(goal).to_owned()
        } else if store.custom_profiles.iter().any(|p| p.id == profile_id) {
            profile_id.to_owned()
        } else {
            return;
        };
        store.active_profile_id = canonical.clone();
        if let Err(err) = state.save_profiles_checked(&store) {
            tracing::warn!("Failed to persist active profile from tray: {err}");
            return;
        }
        (store, canonical)
    };

    let snap = state.manager.snapshot();
    let is_active = matches!(
        snap.status,
        EngineStatus::Starting | EngineStatus::Running { .. } | EngineStatus::Unhealthy { .. }
    );
    let mut restarted = false;
    if is_active && !state.tuner.is_running() {
        let _coord = lock_unpoisoned(&state.engine_lifecycle_coord);
        if !state.tuner.is_running() {
            let settings = state.load_settings_synchronized();
            let options = lifecycle_options_from_settings(&settings, &state.system_guard);
            if snap.engine_kind == EngineKind::Ollama {
                let model_name = snap
                    .active_model
                    .as_deref()
                    .map(|p| p.to_string_lossy().into_owned())
                    .filter(|s| !s.is_empty());
                if let Some(bin) = snap.binary_path.as_deref()
                    && let Ok(cfg) =
                        resolve_profile_ollama_config(&state, &canonical, model_name.as_deref())
                    && state
                        .manager
                        .start_ollama(bin, cfg, model_name, options)
                        .is_ok()
                {
                    restarted = true;
                }
            } else if let (Some(bin), Some(model)) =
                (snap.binary_path.as_deref(), snap.active_model.as_deref())
                && let Ok(cfg) = resolve_profile_launch_config(&state, &canonical, model, bin)
            {
                let mut opts = options;
                if let Some(prio) =
                    resolve_lightweight_priority_override(&state, &canonical, model, bin)
                {
                    opts.system_tuning.process_priority = prio;
                }
                if state.manager.start(bin, cfg, opts).is_ok() {
                    restarted = true;
                }
            }
        }
    }

    let tray_opt = state.tray.lock().ok().and_then(|g| g.as_ref().cloned());
    if let Some(tray) = tray_opt {
        let entries = tray_entries_from_store(&store);
        let modified_plan = state.system_guard.active_modified_power_plan_name();
        tray.sync_state(
            &state.manager.snapshot().status,
            Some(&canonical),
            Some(&entries),
            modified_plan.as_deref(),
        );
    }

    state
        .web_panel
        .broadcast_profile_changed(&canonical, restarted);
    let _ = app_handle.emit(
        "profiles://active-changed",
        ProfileChangedEvent {
            active_profile_id: canonical,
            restarted,
        },
    );
}

/// Launches the engine from the system tray using the last used model and active profile.
pub fn launch_active_profile_from_tray(app_handle: &tauri::AppHandle<tauri::Wry>) -> bool {
    let state = app_handle.state::<AppEngineState>();
    let _coord = lock_unpoisoned(&state.engine_lifecycle_coord);
    if state.tuner.is_running() {
        tracing::warn!("Skipped tray engine launch while autotuner is running");
        return false;
    }
    let settings = state.load_settings_synchronized();
    let store = state.load_profiles_synchronized();
    let active_id = store.resolve_active_profile_id();
    let options = lifecycle_options_from_settings(&settings, &state.system_guard);

    if settings.active_engine_kind == EngineKind::Ollama {
        let Some(bin) = discover_ollama_binary(settings.ollama_binary_path.as_deref()) else {
            return false;
        };
        let model_name = settings.ollama_model.clone();
        let Ok(cfg) = resolve_profile_ollama_config(&state, &active_id, model_name.as_deref())
        else {
            return false;
        };
        return state
            .manager
            .start_ollama(&bin, cfg, model_name, options)
            .is_ok();
    }

    let Some(model_path) = settings.last_model_path.as_ref().filter(|p| p.is_file()) else {
        return false;
    };
    let Ok(bin) = resolve_active_server_binary(&state.paths, None) else {
        return false;
    };
    let Ok(cfg) = resolve_profile_launch_config(&state, &active_id, model_path, &bin) else {
        return false;
    };
    let mut opts = options;
    if let Some(prio) = resolve_lightweight_priority_override(&state, &active_id, model_path, &bin)
    {
        opts.system_tuning.process_priority = prio;
    }
    state.manager.start(&bin, cfg, opts).is_ok()
}

#[tauri::command]
fn get_app_info() -> AppInfo {
    build_app_info()
}

/// Response payload returned by `export_hw_profile_v1` for copying into SpeedIA Web.
#[derive(Debug, Clone, Serialize)]
pub struct HwProfileExportResponse {
    pub profile: speedia_core::hw_profile::HwProfileV1,
    pub json: String,
    pub saved_to_config: bool,
}

#[tauri::command]
async fn detect_hardware(
    state: tauri::State<'_, AppEngineState>,
) -> Result<HardwareFingerprint, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let hw =
            collect_hardware_for_platform(temp_state.platform.as_ref(), &temp_state.paths, None);
        if let Err(err) = save_hw_profile(&temp_state.paths, &hw) {
            tracing::warn!("Could not persist hw_profile.json: {err}");
        }
        Ok(hw)
    })
    .await
    .map_err(|err| format!("Hardware detection task failed: {err}"))?
}

#[tauri::command]
async fn export_hw_profile_v1(
    state: tauri::State<'_, AppEngineState>,
) -> Result<HwProfileExportResponse, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let hw =
            collect_hardware_for_platform(temp_state.platform.as_ref(), &temp_state.paths, None);
        let profile = speedia_core::hw_profile::HwProfileV1::from_hardware(&hw)
            .map_err(|err| err.to_string())?;
        let json = profile.to_json_pretty().map_err(|err| err.to_string())?;
        let saved_to_config = match save_hw_profile(&temp_state.paths, &hw) {
            Ok(_) => true,
            Err(err) => {
                tracing::warn!("Could not persist hw_profile.json: {err}");
                false
            }
        };
        Ok(HwProfileExportResponse {
            profile,
            json,
            saved_to_config,
        })
    })
    .await
    .map_err(|err| format!("Hardware profile export task failed: {err}"))?
}

#[tauri::command]
async fn get_model_size_recommendation(
    state: tauri::State<'_, AppEngineState>,
) -> Result<ModelSizeRecommendation, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let hw =
            collect_hardware_for_platform(temp_state.platform.as_ref(), &temp_state.paths, None);
        Ok(recommend_model_size(&hw))
    })
    .await
    .map_err(|err| format!("Model size recommendation task failed: {err}"))?
}

#[tauri::command]
async fn plan_model(
    state: tauri::State<'_, AppEngineState>,
    model_path: String,
    target_ctx: Option<u32>,
    kv_cache_type: Option<KvCacheType>,
) -> Result<PlanModelResponse, String> {
    let temp_state = state.inner().clone();
    let path = PathBuf::from(model_path);
    tauri::async_runtime::spawn_blocking(move || {
        validate_ipc_local_path(&path, "model_path")?;
        let model = read_model_info(&path).map_err(|err| err.to_string())?;
        let hardware =
            collect_hardware_for_platform(temp_state.platform.as_ref(), &temp_state.paths, None);
        let request = PlanRequest {
            target_ctx,
            kv_cache_type: kv_cache_type.unwrap_or_default(),
            goal: None,
        };
        let plan = plan_memory(&hardware, &model, &request);
        Ok(PlanModelResponse {
            hardware,
            model,
            plan,
        })
    })
    .await
    .map_err(|err| format!("Memory planning task failed: {err}"))?
}

#[tauri::command]
async fn list_engines(
    state: tauri::State<'_, AppEngineState>,
) -> Result<EngineListResponse, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let settings = temp_state.load_settings_checked();
        let probe_live = settings.active_engine_kind == EngineKind::Ollama
            || temp_state.manager.snapshot().engine_kind == EngineKind::Ollama;
        Ok(build_engine_list_response(
            &temp_state,
            settings,
            probe_live,
        ))
    })
    .await
    .map_err(|err| format!("Engine listing task failed: {err}"))?
}

#[tauri::command]
async fn set_engine_kind(
    state: tauri::State<'_, AppEngineState>,
    kind: EngineKind,
) -> Result<EngineListResponse, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || set_engine_kind_for_state(&temp_state, kind))
        .await
        .map_err(|err| format!("Switching engine backend failed: {err}"))?
}

/// Persists whether `llama-server` requires an ephemeral per-session API key (SPD-01).
pub fn set_engine_require_api_key_for_state(
    state: &AppEngineState,
    require_api_key: bool,
) -> Result<EngineListResponse, String> {
    let updated = {
        let _guard = lock_unpoisoned(&state.settings_io_lock);
        let mut settings = state.load_settings_checked();
        settings.require_api_key = require_api_key;
        state.save_settings_checked(&settings)?;
        settings
    };
    Ok(build_engine_list_response(state, updated, false))
}

#[tauri::command]
async fn set_engine_require_api_key(
    state: tauri::State<'_, AppEngineState>,
    require_api_key: bool,
) -> Result<EngineListResponse, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        set_engine_require_api_key_for_state(&temp_state, require_api_key)
    })
    .await
    .map_err(|err| format!("Updating API key setting failed: {err}"))?
}

/// Returns the ephemeral API key for the active `llama-server` session (desktop-only IPC).
/// Never exposed over the local web panel HTTP boundary (SPD-01).
#[tauri::command]
fn get_active_engine_api_key(state: tauri::State<'_, AppEngineState>) -> Option<String> {
    state.manager.active_api_key()
}

#[tauri::command]
async fn get_ollama_status(
    state: tauri::State<'_, AppEngineState>,
) -> Result<OllamaDiscoveryInfo, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let settings = temp_state.load_settings_checked();
        let mut info = build_ollama_discovery_info_for_state(&temp_state, &settings, true);
        let hw =
            collect_hardware_for_platform(temp_state.platform.as_ref(), &temp_state.paths, None);
        populate_ollama_size_estimates(&mut info, &hw);
        Ok(info)
    })
    .await
    .map_err(|err| format!("Ollama status check failed: {err}"))?
}

/// Persists a user-selected Ollama executable, activates Ollama mode, and notifies the web panel.
pub fn apply_ollama_binary_for_state(
    state: &AppEngineState,
    resolved: PathBuf,
) -> Result<EngineListResponse, String> {
    let settings = {
        let _guard = lock_unpoisoned(&state.settings_io_lock);
        let mut settings = state.load_settings_checked();
        settings.ollama_binary_path = Some(resolved);
        settings.active_engine_kind = EngineKind::Ollama;
        state.save_settings_checked(&settings)?;
        settings
    };
    state
        .web_panel
        .broadcast_engine_status(&state.manager.snapshot());
    Ok(build_engine_list_response(state, settings, true))
}

#[tauri::command]
async fn pick_ollama_binary(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
) -> Result<Option<EngineListResponse>, String> {
    let temp_state = state.inner().clone();
    let lang = *lock_unpoisoned(&state.ui_language);
    let filter_name = match lang {
        TrayLanguage::Es => "Ejecutable ollama",
        TrayLanguage::En => "ollama executable",
    };
    tauri::async_runtime::spawn_blocking(move || {
        let dialog = if cfg!(target_os = "windows") {
            app_handle.dialog().file().add_filter(filter_name, &["exe"])
        } else {
            app_handle.dialog().file()
        };
        let Some(selected) = dialog.blocking_pick_file() else {
            return Ok(None);
        };
        let path = selected
            .into_path()
            .map_err(|err| format!("Unsupported file path returned by dialog: {err}"))?;
        validate_ipc_local_path(&path, "ollama_binary_path")?;
        let resolved = resolve_ollama_binary(&path).ok_or_else(|| {
            format!(
                "Selected file must be a local '{}' executable.",
                ollama_exe_name()
            )
        })?;
        apply_ollama_binary_for_state(&temp_state, resolved).map(Some)
    })
    .await
    .map_err(|err| format!("Selecting Ollama executable failed: {err}"))?
}

#[tauri::command]
async fn clear_ollama_binary(
    state: tauri::State<'_, AppEngineState>,
) -> Result<EngineListResponse, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let settings = {
            let _guard = lock_unpoisoned(&temp_state.settings_io_lock);
            let mut settings = temp_state.load_settings_checked();
            settings.ollama_binary_path = None;
            temp_state.save_settings_checked(&settings)?;
            settings
        };
        temp_state
            .web_panel
            .broadcast_engine_status(&temp_state.manager.snapshot());
        Ok(build_engine_list_response(&temp_state, settings, false))
    })
    .await
    .map_err(|err| format!("Clearing Ollama binary path failed: {err}"))?
}

#[tauri::command]
async fn pick_model_file(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
) -> Result<Option<String>, String> {
    let lang = *lock_unpoisoned(&state.ui_language);
    let filter_name = match lang {
        TrayLanguage::Es => "Modelos GGUF",
        TrayLanguage::En => "GGUF Models",
    };
    tauri::async_runtime::spawn_blocking(move || {
        let Some(selected) = app_handle
            .dialog()
            .file()
            .add_filter(filter_name, &["gguf"])
            .blocking_pick_file()
        else {
            return Ok(None);
        };
        let path = selected
            .into_path()
            .map_err(|err| format!("Unsupported file path returned by dialog: {err}"))?;
        validate_ipc_local_path(&path, "model_path")?;
        Ok(Some(path.display().to_string()))
    })
    .await
    .map_err(|err| format!("Model picker task failed: {err}"))?
}

#[tauri::command]
async fn select_engine(
    state: tauri::State<'_, AppEngineState>,
    selected_id: Option<String>,
) -> Result<EngineListResponse, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = lock_unpoisoned(&temp_state.settings_io_lock);
        let mut settings = temp_state.load_settings_checked();
        let trimmed_id = selected_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if let Some(id) = &trimmed_id {
            let discovered = discover_engines(&temp_state.paths, &settings);
            if !discovered.iter().any(|e| &e.id == id) {
                return Err(format!("Engine '{id}' was not found."));
            }
        }
        settings.selected_engine_id = trimmed_id;
        temp_state.save_settings_checked(&settings)?;
        Ok(build_engine_list_response(&temp_state, settings, false))
    })
    .await
    .map_err(|err| format!("Saving engine selection failed: {err}"))?
}

#[tauri::command]
async fn pick_custom_engine_binary(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
) -> Result<Option<EngineListResponse>, String> {
    let temp_state = state.inner().clone();
    let lang = *lock_unpoisoned(&state.ui_language);
    let filter_name = match lang {
        TrayLanguage::Es => "Ejecutable llama-server",
        TrayLanguage::En => "llama-server executable",
    };
    tauri::async_runtime::spawn_blocking(move || {
        let dialog = if cfg!(target_os = "windows") {
            app_handle.dialog().file().add_filter(filter_name, &["exe"])
        } else {
            app_handle.dialog().file()
        };
        let Some(selected) = dialog.blocking_pick_file() else {
            return Ok(None);
        };
        let path = selected
            .into_path()
            .map_err(|err| format!("Unsupported file path returned by dialog: {err}"))?;
        validate_ipc_local_path(&path, "binary_path")?;
        let resolved = resolve_server_binary(&path).ok_or_else(|| {
            format!(
                "Selected file must be a local '{}' executable.",
                server_exe_name()
            )
        })?;
        let _guard = lock_unpoisoned(&temp_state.settings_io_lock);
        let mut settings = temp_state.load_settings_checked();
        settings.custom_binary_path = Some(resolved);
        settings.selected_engine_id = Some("custom:user".to_owned());
        temp_state.save_settings_checked(&settings)?;
        Ok(Some(build_engine_list_response(
            &temp_state,
            settings,
            false,
        )))
    })
    .await
    .map_err(|err| format!("Selecting custom engine binary failed: {err}"))?
}

#[tauri::command]
async fn clear_custom_engine_path(
    state: tauri::State<'_, AppEngineState>,
) -> Result<EngineListResponse, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = lock_unpoisoned(&temp_state.settings_io_lock);
        let mut settings = temp_state.load_settings_checked();
        settings.custom_binary_path = None;
        if settings.selected_engine_id.as_deref() == Some("custom:user") {
            settings.selected_engine_id = None;
        }
        temp_state.save_settings_checked(&settings)?;
        Ok(build_engine_list_response(&temp_state, settings, false))
    })
    .await
    .map_err(|err| format!("Clearing custom engine path failed: {err}"))?
}

fn resolve_release_asset_from_catalog(
    catalog: &ReleaseCatalog,
    tag: &str,
    asset_name: &str,
) -> Result<ReleaseAssetOption, EngineError> {
    validate_release_tag(tag)?;
    validate_asset_name(asset_name)?;
    if catalog.tag != tag {
        return Err(EngineError::NotFound {
            engine: format!("release tag '{tag}'"),
        });
    }
    catalog
        .assets
        .iter()
        .find(|opt| opt.tag == tag && opt.asset_name == asset_name)
        .cloned()
        .ok_or_else(|| EngineError::NotFound {
            engine: format!("{tag}/{asset_name}"),
        })
}

#[tauri::command]
async fn fetch_llama_releases(
    state: tauri::State<'_, AppEngineState>,
) -> Result<ReleaseCatalog, String> {
    let cache = Arc::clone(&state.cached_release_catalog);
    tauri::async_runtime::spawn_blocking(move || {
        let os = TargetOs::current().map_err(|err| err.to_string())?;
        let arch = TargetArch::current().map_err(|err| err.to_string())?;
        let catalog = fetch_llama_release_catalog(os, arch).map_err(|err| err.to_string())?;
        if let Ok(mut guard) = cache.lock() {
            *guard = Some(catalog.clone());
        }
        Ok(catalog)
    })
    .await
    .map_err(|err| format!("Release query task failed: {err}"))?
}

#[tauri::command]
async fn download_llama_release(
    state: tauri::State<'_, AppEngineState>,
    tag: String,
    asset_name: String,
) -> Result<InstalledEngineEntry, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        validate_release_tag(&tag).map_err(|err| err.to_string())?;
        validate_asset_name(&asset_name).map_err(|err| err.to_string())?;

        let _dl_guard = temp_state
            .download_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        let cached_match = temp_state
            .cached_release_catalog
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().cloned())
            .and_then(|cat| resolve_release_asset_from_catalog(&cat, &tag, &asset_name).ok());

        let option = match cached_match {
            Some(opt) => opt,
            None => {
                let os = TargetOs::current().map_err(|err| err.to_string())?;
                let arch = TargetArch::current().map_err(|err| err.to_string())?;
                let fresh = fetch_llama_release_catalog(os, arch).map_err(|err| err.to_string())?;
                if let Ok(mut guard) = temp_state.cached_release_catalog.lock() {
                    *guard = Some(fresh.clone());
                }
                resolve_release_asset_from_catalog(&fresh, &tag, &asset_name)
                    .map_err(|err| err.to_string())?
            }
        };

        let entry = download_and_install_asset(&temp_state.paths, &option)
            .map_err(|err| err.to_string())?;
        {
            let _guard = lock_unpoisoned(&temp_state.settings_io_lock);
            let mut settings = temp_state.load_settings_checked();
            settings.selected_engine_id = Some(entry.id.clone());
            if let Err(err) = temp_state.save_settings_checked(&settings) {
                tracing::warn!(
                    "Failed to persist selected downloaded engine in engine.json: {err}"
                );
            }
        }
        Ok(entry)
    })
    .await
    .map_err(|err| format!("Download task failed: {err}"))?
}

fn accept_managed_engine_for_state(
    state: &AppEngineState,
    id: &str,
) -> Result<InstalledEngineEntry, String> {
    let _dl_guard = lock_unpoisoned(&state.download_lock);
    accept_installed_engine(&state.paths, id).map_err(|err| err.to_string())
}

#[tauri::command]
async fn accept_managed_engine(
    state: tauri::State<'_, AppEngineState>,
    id: String,
) -> Result<InstalledEngineEntry, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || accept_managed_engine_for_state(&temp_state, &id))
        .await
        .map_err(|err| format!("Accept task failed: {err}"))?
}

#[tauri::command]
async fn probe_engine(
    state: tauri::State<'_, AppEngineState>,
) -> Result<EngineProbeResult, String> {
    let paths = state.paths.clone();
    let manager = Arc::clone(&state.manager);
    tauri::async_runtime::spawn_blocking(move || {
        let bin = resolve_active_server_binary(&paths, None).map_err(|e| e.to_string())?;
        manager.probe_cached(&bin).map_err(|e| e.to_string())
    })
    .await
    .map_err(|err| format!("Engine probe task failed: {err}"))?
}

#[tauri::command]
async fn preview_engine_command(
    state: tauri::State<'_, AppEngineState>,
    config: EngineConfig,
) -> Result<CommandPreviewResponse, String> {
    let paths = state.paths.clone();
    let manager = Arc::clone(&state.manager);
    tauri::async_runtime::spawn_blocking(move || {
        if !config.model_path.trim().is_empty() {
            validate_ipc_local_path(Path::new(&config.model_path), "model_path")?;
        }
        preview_command_with_manager(&paths, &manager, None, &config)
            .map(CommandPreviewResponse::from)
    })
    .await
    .map_err(|err| format!("Command preview task failed: {err}"))?
}

#[tauri::command]
async fn preview_ollama_command(
    state: tauri::State<'_, AppEngineState>,
    config: EngineConfig,
    model_name: Option<String>,
    idle_timeout_secs: Option<u64>,
) -> Result<CommandPreviewResponse, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        preview_ollama_command_for_state(
            &temp_state,
            &config,
            model_name.as_deref(),
            idle_timeout_secs,
        )
    })
    .await
    .map_err(|err| format!("Ollama command preview task failed: {err}"))?
}

fn start_ollama_engine_blocking(
    state: &AppEngineState,
    config: EngineConfig,
    model_name: Option<String>,
    mut options: LifecycleOptions,
) -> Result<EngineRuntimeSnapshot, String> {
    let _coord = lock_unpoisoned(&state.engine_lifecycle_coord);
    ensure_tuner_not_running(&state.tuner)?;
    options.validate().map_err(|err| err.to_string())?;
    let trimmed_model = model_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if let Some(ref name) = trimmed_model {
        validate_ollama_model_name(name).map_err(|err| err.to_string())?;
    }
    let current_settings = state.load_settings_checked();
    let bin = discover_ollama_binary(current_settings.ollama_binary_path.as_deref()).ok_or_else(
        || match current_settings.ollama_binary_path.as_deref() {
            Some(configured) => format!(
                "The configured Ollama binary '{}' is missing or no longer valid. Select a valid '{}' executable or clear the custom path.",
                configured.display(),
                ollama_exe_name()
            ),
            None => format!(
                "Could not locate '{}' executable. Install Ollama or browse to its binary.",
                ollama_exe_name()
            ),
        },
    )?;
    // Validate loopback host, port, and env-var mapping before touching settings.
    build_ollama_env(
        &bin.to_string_lossy(),
        &config,
        trimmed_model.as_deref(),
        options.idle_timeout_secs,
    )
    .map_err(|err| err.to_string())?;

    let settings = {
        let _guard = lock_unpoisoned(&state.settings_io_lock);
        let mut settings = state.load_settings_checked();
        settings.active_engine_kind = EngineKind::Ollama;
        settings.ollama_port = config.port;
        settings.ollama_model = trimmed_model.clone();
        settings.idle_timeout_secs = options.idle_timeout_secs;
        settings.auto_restart = options.auto_restart.enabled;
        settings.max_restart_attempts = options.auto_restart.max_attempts;
        settings.switch_power_plan = options.system_tuning.switch_power_plan;
        settings.switch_power_plan_on_battery = options.system_tuning.switch_power_plan_on_battery;
        settings.process_priority = options.system_tuning.process_priority;
        settings.system_dry_run = options.system_tuning.dry_run || state.system_guard.is_dry_run();
        if let Err(err) = state.save_settings_checked(&settings) {
            tracing::warn!("Failed to persist Ollama settings before launch: {err}");
        }
        settings
    };

    state.system_guard.set_preferences(
        settings.switch_power_plan,
        settings.switch_power_plan_on_battery,
        settings.process_priority,
        settings.system_dry_run,
    );
    options.system_tuning = SystemTuningOptions {
        switch_power_plan: settings.switch_power_plan,
        switch_power_plan_on_battery: settings.switch_power_plan_on_battery,
        process_priority: settings.process_priority,
        dry_run: options.system_tuning.dry_run || settings.system_dry_run,
    };

    state
        .manager
        .start_ollama(&bin, config, trimmed_model, options)
        .map_err(|err| err.to_string())
}

#[tauri::command]
async fn start_ollama_engine(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
    config: EngineConfig,
    model_name: Option<String>,
    options: LifecycleOptions,
) -> Result<EngineRuntimeSnapshot, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _ = &app_handle;
        start_ollama_engine_blocking(&temp_state, config, model_name, options)
    })
    .await
    .map_err(|err| format!("Ollama start task failed: {err}"))?
}

fn ensure_tuner_not_running(tuner: &TunerController) -> Result<(), String> {
    if tuner.is_running() {
        return Err(
            "Cannot start or restart the inference server while optimization (llama-bench) is running. Wait for it to finish or cancel optimization first."
                .to_owned(),
        );
    }
    Ok(())
}

fn start_engine_blocking(
    state: &AppEngineState,
    config: EngineConfig,
    options: LifecycleOptions,
    priority_override: Option<ProcessPriority>,
) -> Result<EngineRuntimeSnapshot, String> {
    let _coord = lock_unpoisoned(&state.engine_lifecycle_coord);
    start_engine_blocking_coordinated(state, config, options, priority_override)
}

fn start_engine_blocking_coordinated(
    state: &AppEngineState,
    config: EngineConfig,
    mut options: LifecycleOptions,
    priority_override: Option<ProcessPriority>,
) -> Result<EngineRuntimeSnapshot, String> {
    ensure_tuner_not_running(&state.tuner)?;
    config.validate().map_err(|err| err.to_string())?;
    options.validate().map_err(|err| err.to_string())?;
    validate_ipc_local_path(Path::new(&config.model_path), "model_path")?;
    let bin = resolve_active_server_binary(&state.paths, None).map_err(|e| e.to_string())?;

    let settings = {
        let _guard = lock_unpoisoned(&state.settings_io_lock);
        let mut settings = state.load_settings_checked();
        settings.active_engine_kind = EngineKind::LlamaCpp;
        settings.host = config.host.clone();
        settings.port = config.port;
        settings.idle_timeout_secs = options.idle_timeout_secs;
        settings.auto_restart = options.auto_restart.enabled;
        settings.max_restart_attempts = options.auto_restart.max_attempts;
        settings.switch_power_plan = options.system_tuning.switch_power_plan;
        settings.switch_power_plan_on_battery = options.system_tuning.switch_power_plan_on_battery;
        // Preserve the user's global priority preference when a profile supplies a per-launch override.
        if priority_override.is_none() {
            settings.process_priority = options.system_tuning.process_priority;
        }
        settings.system_dry_run = options.system_tuning.dry_run || state.system_guard.is_dry_run();
        if !config.model_path.trim().is_empty() {
            settings.last_model_path = Some(PathBuf::from(&config.model_path));
        }
        if let Err(err) = state.save_settings_checked(&settings) {
            tracing::warn!("Failed to persist engine settings before launch: {err}");
        }
        settings
    };

    state.system_guard.set_preferences(
        settings.switch_power_plan,
        settings.switch_power_plan_on_battery,
        settings.process_priority,
        settings.system_dry_run,
    );
    options.system_tuning = SystemTuningOptions {
        switch_power_plan: settings.switch_power_plan,
        switch_power_plan_on_battery: settings.switch_power_plan_on_battery,
        process_priority: priority_override.unwrap_or(settings.process_priority),
        dry_run: options.system_tuning.dry_run || settings.system_dry_run,
    };

    state
        .manager
        .start(&bin, config, options)
        .map_err(|err| err.to_string())
}

#[tauri::command]
async fn start_engine(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
    config: EngineConfig,
    options: LifecycleOptions,
) -> Result<EngineRuntimeSnapshot, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        // `manager.start` already emits `system://safety-updated` via the status listener.
        let _ = &app_handle;
        start_engine_blocking(&temp_state, config, options, None)
    })
    .await
    .map_err(|err| format!("Engine start task failed: {err}"))?
}

#[tauri::command]
async fn stop_engine(
    state: tauri::State<'_, AppEngineState>,
) -> Result<EngineRuntimeSnapshot, String> {
    let manager = Arc::clone(&state.manager);
    tauri::async_runtime::spawn_blocking(move || manager.stop().map_err(|err| err.to_string()))
        .await
        .map_err(|err| format!("Engine stop task failed: {err}"))?
}

/// Restarts the last launched engine only when it matches the currently selected engine kind (H6-03).
pub fn restart_engine_for_state(state: &AppEngineState) -> Result<EngineRuntimeSnapshot, String> {
    let _coord = lock_unpoisoned(&state.engine_lifecycle_coord);
    ensure_tuner_not_running(&state.tuner)?;
    let settings = state.load_settings_checked();
    let snap = state.manager.snapshot();
    if snap.binary_path.is_some() && snap.engine_kind != settings.active_engine_kind {
        return Err(
            "Selected engine changed since the last launch. Use Launch to start the selected engine instead of Restart."
                .to_owned(),
        );
    }
    let options = lifecycle_options_from_settings(&settings, &state.system_guard);
    state
        .manager
        .restart_with_options(options)
        .map_err(|err| err.to_string())
}

#[tauri::command]
async fn restart_engine(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
) -> Result<EngineRuntimeSnapshot, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _ = &app_handle;
        restart_engine_for_state(&temp_state)
    })
    .await
    .map_err(|err| format!("Engine restart task failed: {err}"))?
}

#[tauri::command]
fn get_engine_status(state: tauri::State<'_, AppEngineState>) -> EngineRuntimeSnapshot {
    state.manager.snapshot()
}

#[tauri::command]
fn get_engine_logs(
    state: tauri::State<'_, AppEngineState>,
    since_seq: Option<u64>,
    limit: Option<usize>,
) -> LogSnapshot {
    let bounded = limit.unwrap_or(500).clamp(1, MAX_ENGINE_LOGS_LIMIT);
    state.manager.logs_since(since_seq, bounded)
}

#[tauri::command]
fn clear_engine_logs(state: tauri::State<'_, AppEngineState>) {
    state.manager.clear_log_buffer();
}

#[tauri::command]
async fn get_system_safety_status(
    state: tauri::State<'_, AppEngineState>,
) -> Result<SystemSafetySnapshot, String> {
    let guard = Arc::clone(&state.system_guard);
    tauri::async_runtime::spawn_blocking(move || guard.snapshot())
        .await
        .map_err(|err| format!("System safety query failed: {err}"))
}

#[tauri::command]
async fn update_system_safety_settings(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
    switch_power_plan: bool,
    switch_power_plan_on_battery: Option<bool>,
    process_priority: ProcessPriority,
    dry_run: bool,
) -> Result<SystemSafetySnapshot, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let engine_active = matches!(
            temp_state.manager.snapshot().status,
            EngineStatus::Starting | EngineStatus::Running { .. } | EngineStatus::Unhealthy { .. }
        );
        if engine_active && dry_run != temp_state.system_guard.is_dry_run() {
            return Err(
                "Stop the running inference server before changing dry-run mode.".to_owned(),
            );
        }
        let allow_on_battery = {
            let _guard = lock_unpoisoned(&temp_state.settings_io_lock);
            let mut settings = temp_state.load_settings_checked();
            let allow_on_battery =
                switch_power_plan_on_battery.unwrap_or(settings.switch_power_plan_on_battery);
            settings.switch_power_plan = switch_power_plan;
            settings.switch_power_plan_on_battery = allow_on_battery;
            settings.process_priority = process_priority;
            settings.system_dry_run = dry_run;
            temp_state.save_settings_checked(&settings)?;
            allow_on_battery
        };
        temp_state.system_guard.set_preferences(
            switch_power_plan,
            allow_on_battery,
            process_priority,
            dry_run,
        );
        let snap = temp_state.system_guard.snapshot();
        let _ = app_handle.emit("system://safety-updated", &snap);
        Ok(snap)
    })
    .await
    .map_err(|err| format!("Failed to update safety settings: {err}"))?
}

#[tauri::command]
async fn run_startup_recovery(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
) -> Result<RecoveryReport, String> {
    let guard = Arc::clone(&state.system_guard);
    tauri::async_runtime::spawn_blocking(move || {
        let report = guard.recover_on_startup();
        let _ = app_handle.emit("system://safety-updated", guard.snapshot());
        report
    })
    .await
    .map_err(|err| format!("Startup recovery task failed: {err}"))
}

#[tauri::command]
fn dismiss_recovery_notice(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
) -> SystemSafetySnapshot {
    state.system_guard.dismiss_recovery_notice();
    let snap = state.system_guard.snapshot();
    let _ = app_handle.emit("system://safety-updated", &snap);
    snap
}

#[tauri::command]
fn get_quarantine_notices(state: tauri::State<'_, AppEngineState>) -> Vec<String> {
    state.quarantine_notices()
}

#[tauri::command]
fn dismiss_quarantine_notices(state: tauri::State<'_, AppEngineState>) {
    state.dismiss_quarantine_notices();
}

#[tauri::command]
fn clear_dry_run_log(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
) -> SystemSafetySnapshot {
    state.system_guard.clear_dry_run_log();
    let snap = state.system_guard.snapshot();
    let _ = app_handle.emit("system://safety-updated", &snap);
    snap
}

#[tauri::command]
fn set_ui_language(state: tauri::State<'_, AppEngineState>, lang: String) {
    let parsed = TrayLanguage::from_code(&lang);
    *lock_unpoisoned(&state.ui_language) = parsed;
    let status = state.manager.snapshot().status;
    let store = state.load_profiles_checked();
    let active_id = store.resolve_active_profile_id();
    let entries = tray_entries_from_store(&store);
    if let Ok(guard) = state.tray.lock()
        && let Some(tray) = guard.as_ref()
    {
        let modified_plan = state.system_guard.active_modified_power_plan_name();
        tray.set_language(
            parsed,
            status,
            Some(active_id),
            Some(entries),
            modified_plan,
        );
    }
}

#[tauri::command]
fn get_param_catalog() -> ParamCatalog {
    ParamCatalog::default_catalog().clone()
}

#[tauri::command]
async fn list_profiles(
    state: tauri::State<'_, AppEngineState>,
    model_path: Option<String>,
) -> Result<ProfileCatalogResponse, String> {
    let temp_state = state.inner().clone();

    tauri::async_runtime::spawn_blocking(move || {
        let model_buf = validate_optional_model_path(model_path.as_deref())?;
        build_profile_catalog_for_state(&temp_state, model_buf.as_deref(), None)
    })
    .await
    .map_err(|err| format!("Failed to list profiles: {err}"))?
}

#[tauri::command]
async fn set_active_profile(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
    profile_id: String,
    apply_to_running: Option<bool>,
) -> Result<ProfileCatalogResponse, String> {
    let temp_state = state.inner().clone();

    tauri::async_runtime::spawn_blocking(move || {
        validate_ipc_profile_id(&profile_id)?;
        let (store, canonical) = {
            let _guard = lock_unpoisoned(&temp_state.profiles_io_lock);
            let mut store = temp_state.load_profiles_checked();
            let canonical = if let Some(goal) = builtin_goal_for_id(&profile_id) {
                builtin_id_for_goal(goal).to_owned()
            } else if store.custom_profiles.iter().any(|p| p.id == profile_id) {
                profile_id
            } else {
                return Err(format!("Profile '{profile_id}' was not found."));
            };

            store.active_profile_id = canonical.clone();
            temp_state.save_profiles_checked(&store)?;
            (store, canonical)
        };
        sync_tray_from_state(&temp_state, &store);

        let mut restarted = false;
        let snap = temp_state.manager.snapshot();
        let is_active = matches!(
            snap.status,
            EngineStatus::Starting | EngineStatus::Running { .. } | EngineStatus::Unhealthy { .. }
        );
        if apply_to_running.unwrap_or(false) && is_active {
            let _coord = lock_unpoisoned(&temp_state.engine_lifecycle_coord);
            ensure_tuner_not_running(&temp_state.tuner)?;
            let settings = temp_state.load_settings_synchronized();
            let options = lifecycle_options_from_settings(&settings, &temp_state.system_guard);
            if snap.engine_kind == EngineKind::Ollama {
                if let Some(bin) = snap.binary_path.as_deref() {
                    let model_name = snap
                        .active_model
                        .as_deref()
                        .map(|p| p.to_string_lossy().into_owned())
                        .filter(|s| !s.is_empty());
                    let cfg = resolve_profile_ollama_config(
                        &temp_state,
                        &canonical,
                        model_name.as_deref(),
                    )?;
                    temp_state
                        .manager
                        .start_ollama(bin, cfg, model_name, options)
                        .map_err(|err| err.to_string())?;
                    restarted = true;
                }
            } else if let (Some(bin), Some(model)) =
                (snap.binary_path.as_deref(), snap.active_model.as_deref())
            {
                let cfg = resolve_profile_launch_config(&temp_state, &canonical, model, bin)?;
                let mut opts = options;
                if let Some(prio) =
                    resolve_lightweight_priority_override(&temp_state, &canonical, model, bin)
                {
                    opts.system_tuning.process_priority = prio;
                }
                temp_state
                    .manager
                    .start(bin, cfg, opts)
                    .map_err(|err| err.to_string())?;
                restarted = true;
            }
        }

        temp_state
            .web_panel
            .broadcast_profile_changed(&canonical, restarted);
        let _ = app_handle.emit(
            "profiles://active-changed",
            ProfileChangedEvent {
                active_profile_id: canonical,
                restarted,
            },
        );
        let active_model = if snap.engine_kind == EngineKind::Ollama {
            None
        } else {
            snap.active_model.as_deref()
        };
        let active_bin = if snap.engine_kind == EngineKind::Ollama {
            None
        } else {
            snap.binary_path.as_deref()
        };
        build_profile_catalog_for_state(&temp_state, active_model, active_bin)
    })
    .await
    .map_err(|err| format!("Failed to set active profile: {err}"))?
}

#[tauri::command]
async fn save_custom_profile(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
    id: Option<String>,
    name: String,
    goal: OptimizationGoal,
    description: Option<String>,
    config: EngineConfig,
) -> Result<ProfileCatalogResponse, String> {
    let temp_state = state.inner().clone();

    tauri::async_runtime::spawn_blocking(move || {
        let (store, saved_id) = {
            let _guard = lock_unpoisoned(&temp_state.profiles_io_lock);
            let mut store = temp_state.load_profiles_checked();
            let profile = Profile {
                schema: PROFILE_SCHEMA_V1.to_owned(),
                id: id.unwrap_or_default(),
                name,
                goal,
                builtin: false,
                description,
                config,
                bench_result: None,
                updated_at_unix_ms: now_unix_ms(),
            };
            let saved_id = store
                .upsert_custom(profile)
                .map_err(|err| err.to_string())?;
            store.active_profile_id = saved_id.clone();
            temp_state.save_profiles_checked(&store)?;
            (store, saved_id)
        };
        sync_tray_from_state(&temp_state, &store);
        temp_state
            .web_panel
            .broadcast_profile_changed(&saved_id, false);
        let _ = app_handle.emit(
            "profiles://active-changed",
            ProfileChangedEvent {
                active_profile_id: saved_id,
                restarted: false,
            },
        );
        build_profile_catalog_for_state(&temp_state, None, None)
    })
    .await
    .map_err(|err| format!("Failed to save custom profile: {err}"))?
}

#[tauri::command]
async fn delete_custom_profile(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
    profile_id: String,
) -> Result<ProfileCatalogResponse, String> {
    let temp_state = state.inner().clone();

    tauri::async_runtime::spawn_blocking(move || {
        validate_ipc_profile_id(&profile_id)?;
        let store = {
            let _guard = lock_unpoisoned(&temp_state.profiles_io_lock);
            let mut store = temp_state.load_profiles_checked();
            store
                .delete_custom(&profile_id)
                .map_err(|err| err.to_string())?;
            temp_state.save_profiles_checked(&store)?;
            store
        };
        sync_tray_from_state(&temp_state, &store);
        let active_id = store.resolve_active_profile_id();
        temp_state
            .web_panel
            .broadcast_profile_changed(&active_id, false);
        let _ = app_handle.emit(
            "profiles://active-changed",
            ProfileChangedEvent {
                active_profile_id: active_id,
                restarted: false,
            },
        );
        build_profile_catalog_for_state(&temp_state, None, None)
    })
    .await
    .map_err(|err| format!("Failed to delete custom profile: {err}"))?
}

#[tauri::command]
async fn export_profile_json(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
    profile_id: String,
    model_path: Option<String>,
) -> Result<Option<String>, String> {
    let temp_state = state.inner().clone();

    tauri::async_runtime::spawn_blocking(move || {
        validate_ipc_profile_id(&profile_id)?;
        let model_buf = validate_optional_model_path(model_path.as_deref())?;
        let catalog_res = build_profile_catalog_for_state(&temp_state, model_buf.as_deref(), None)?;
        let resolved = catalog_res
            .profiles
            .into_iter()
            .find(|r| r.profile.id == profile_id)
            .ok_or_else(|| format!("Profile '{profile_id}' was not found."))?;
        let default_name = safe_export_file_name(&resolved.profile.id);
        let filter_name = match *lock_unpoisoned(&temp_state.ui_language) {
            TrayLanguage::Es => "Perfil JSON de SpeedIA",
            TrayLanguage::En => "SpeedIA Profile JSON",
        };
        let Some(selected) = app_handle
            .dialog()
            .file()
            .set_file_name(&default_name)
            .add_filter(filter_name, &["json"])
            .blocking_save_file()
        else {
            return Ok(None);
        };
        let dest = selected
            .into_path()
            .map_err(|err| format!("Unsupported file path returned by dialog: {err}"))?;
        validate_profile_export_path(&temp_state.paths, &dest)?;
        resolved
            .profile
            .export_to_path(&dest)
            .map_err(|err| err.to_string())?;
        Ok(Some(dest.display().to_string()))
    })
    .await
    .map_err(|err| format!("Failed to export profile: {err}"))?
}

#[tauri::command]
async fn import_profile_json(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
) -> Result<Option<ProfileCatalogResponse>, String> {
    let temp_state = state.inner().clone();

    tauri::async_runtime::spawn_blocking(move || {
        let filter_name = match *lock_unpoisoned(&temp_state.ui_language) {
            TrayLanguage::Es => "Perfil JSON de SpeedIA",
            TrayLanguage::En => "SpeedIA Profile JSON",
        };
        let Some(selected) = app_handle
            .dialog()
            .file()
            .add_filter(filter_name, &["json"])
            .blocking_pick_file()
        else {
            return Ok(None);
        };
        let source_path = selected
            .into_path()
            .map_err(|err| format!("Unsupported file path returned by dialog: {err}"))?;
        validate_ipc_local_path(&source_path, "profile import path")?;
        if !has_json_extension(&source_path) {
            return Err("Profile import file must have a .json extension.".to_owned());
        }
        let imported = Profile::import_from_path(&source_path).map_err(|err| err.to_string())?;
        let (store, assigned_id) = {
            let _guard = lock_unpoisoned(&temp_state.profiles_io_lock);
            let mut store = temp_state.load_profiles_checked();
            let assigned_id = store
                .import_profile(imported)
                .map_err(|err| err.to_string())?;
            store.active_profile_id = assigned_id.clone();
            temp_state.save_profiles_checked(&store)?;
            (store, assigned_id)
        };
        sync_tray_from_state(&temp_state, &store);
        temp_state
            .web_panel
            .broadcast_profile_changed(&assigned_id, false);
        let _ = app_handle.emit(
            "profiles://active-changed",
            ProfileChangedEvent {
                active_profile_id: assigned_id,
                restarted: false,
            },
        );
        build_profile_catalog_for_state(&temp_state, None, None).map(Some)
    })
    .await
    .map_err(|err| format!("Failed to import profile: {err}"))?
}

/// Error returned by [`launch_with_profile_for_web_panel`] distinguishing invalid IDs, policy conflicts, and launch errors.
pub(crate) enum WebPanelLaunchError {
    BadRequest(&'static str),
    Policy(&'static str),
    Launch(String),
}

/// Core profile-launch helper shared by desktop IPC and the local web panel (`POST /api/engine/start`).
pub(crate) fn launch_with_profile_for_state(
    state: &AppEngineState,
    profile_id: &str,
    model_path: &Path,
    config_override: Option<EngineConfig>,
    options: LifecycleOptions,
) -> Result<EngineRuntimeSnapshot, String> {
    launch_with_profile_inner(
        state,
        profile_id,
        model_path,
        config_override,
        options,
        None::<fn(&AppEngineState, &EngineSettings) -> Result<(), WebPanelLaunchError>>,
    )
    .map_err(|err| match err {
        WebPanelLaunchError::BadRequest(msg) | WebPanelLaunchError::Policy(msg) => msg.to_owned(),
        WebPanelLaunchError::Launch(msg) => msg,
    })
}

/// Launches a profile from the local web panel while validating policy checks both before
/// reading model/binary files and atomically under `engine_lifecycle_coord` BEFORE mutating
/// persisted settings/profiles or touching any running engine.
pub(crate) fn launch_with_profile_for_web_panel<F>(
    state: &AppEngineState,
    profile_id: &str,
    model_path: &Path,
    options: LifecycleOptions,
    policy_check: F,
) -> Result<EngineRuntimeSnapshot, WebPanelLaunchError>
where
    F: Fn(&AppEngineState, &EngineSettings) -> Result<(), WebPanelLaunchError>,
{
    launch_with_profile_inner(
        state,
        profile_id,
        model_path,
        None,
        options,
        Some(policy_check),
    )
}

fn launch_with_profile_inner<F>(
    state: &AppEngineState,
    profile_id: &str,
    model_path: &Path,
    config_override: Option<EngineConfig>,
    options: LifecycleOptions,
    policy_check: Option<F>,
) -> Result<EngineRuntimeSnapshot, WebPanelLaunchError>
where
    F: Fn(&AppEngineState, &EngineSettings) -> Result<(), WebPanelLaunchError>,
{
    validate_ipc_profile_id(profile_id).map_err(WebPanelLaunchError::Launch)?;
    if model_path.as_os_str().is_empty() {
        return Err(WebPanelLaunchError::Launch(
            "Please select a .gguf model file before launching.".to_owned(),
        ));
    }
    validate_ipc_local_path(model_path, "model_path").map_err(WebPanelLaunchError::Launch)?;

    // Pre-validate policy, folder containment, and profile existence BEFORE probing binaries
    // or reading GGUF headers from disk (while keeping atomic revalidation under lifecycle lock).
    if let Some(ref check) = policy_check {
        let current_settings = state.load_settings_synchronized();
        check(state, &current_settings)?;
    }

    let bin = resolve_active_server_binary(&state.paths, None)
        .map_err(|e| WebPanelLaunchError::Launch(e.to_string()))?;

    // Read-only preparation (GGUF metadata, engine probe, benchmark cache lookup) happens OUTSIDE
    // `engine_lifecycle_coord` so policy revalidation runs immediately before mutating state or spawning.
    let canonical = if let Some(goal) = builtin_goal_for_id(profile_id) {
        builtin_id_for_goal(goal).to_owned()
    } else {
        profile_id.to_owned()
    };

    let has_override = config_override.is_some();
    let config = match config_override {
        Some(mut cfg) => {
            cfg.model_path = model_path.to_string_lossy().into_owned();
            cfg
        }
        None => resolve_profile_launch_config(state, &canonical, model_path, &bin)
            .map_err(WebPanelLaunchError::Launch)?,
    };

    let priority_override = if has_override {
        None
    } else {
        resolve_lightweight_priority_override(state, &canonical, model_path, &bin)
    };

    let coord_guard = lock_unpoisoned(&state.engine_lifecycle_coord);
    ensure_tuner_not_running(&state.tuner).map_err(WebPanelLaunchError::Launch)?;
    if let Some(check) = policy_check {
        let current_settings = {
            let _sg = lock_unpoisoned(&state.settings_io_lock);
            state.load_settings_checked()
        };
        check(state, &current_settings)?;
    }

    let store = {
        let _guard = lock_unpoisoned(&state.profiles_io_lock);
        let mut store = state.load_profiles_checked();
        store.active_profile_id = canonical.clone();
        if let Err(err) = state.save_profiles_checked(&store) {
            tracing::warn!("Failed to persist active profile before launch: {err}");
        }
        store
    };

    let snap = start_engine_blocking_coordinated(state, config, options, priority_override)
        .map_err(WebPanelLaunchError::Launch)?;
    drop(coord_guard);

    sync_tray_from_state(state, &store);
    state.web_panel.broadcast_profile_changed(&canonical, false);
    if let Some(handle) = lock_unpoisoned(&state.app_handle).as_ref() {
        let _ = handle.emit(
            "profiles://active-changed",
            ProfileChangedEvent {
                active_profile_id: canonical,
                restarted: false,
            },
        );
    }
    Ok(snap)
}

#[tauri::command]
async fn launch_with_profile(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
    profile_id: String,
    model_path: String,
    config_override: Option<EngineConfig>,
    options: LifecycleOptions,
) -> Result<EngineRuntimeSnapshot, String> {
    let temp_state = state.inner().clone();
    let _ = &app_handle;

    tauri::async_runtime::spawn_blocking(move || {
        let model = PathBuf::from(model_path.trim());
        launch_with_profile_for_state(&temp_state, &profile_id, &model, config_override, options)
    })
    .await
    .map_err(|err| format!("Failed to launch with profile: {err}"))?
}

fn find_cached_tuner_report(
    state: &AppEngineState,
    hardware: &HardwareFingerprint,
    model: &ModelInfo,
    identity: &BenchCacheIdentity,
) -> Option<TunerReport> {
    let query = BenchCacheQuery::for_environment(
        &state.paths,
        hardware,
        model,
        identity,
        Some(&state.bench_io_lock),
    );
    let lookup = find_cached_tuner_report_for_paths(&query);
    if let Some(msg) = lookup.cache_warning {
        tracing::warn!("{msg}");
        state.record_quarantine_notice(msg);
    }
    lookup.report
}

fn build_tuner_status_snapshot(
    state: &AppEngineState,
    model_path: Option<&Path>,
    binary_path: Option<&Path>,
) -> TunerRuntimeSnapshot {
    let mut snap = state.tuner.snapshot();
    if snap.state == TunerStateKind::Running {
        return snap;
    }

    let resolved_bin = resolve_active_server_binary(&state.paths, binary_path).ok();
    let probed = resolved_bin
        .as_deref()
        .and_then(|bin| state.manager.probe_cached(bin).ok());
    let cache_identity = state
        .resolve_bench_cache_identity(resolved_bin.as_deref().or(binary_path), probed.as_ref());
    let hardware = collect_hardware_for_platform(
        state.platform.as_ref(),
        &state.paths,
        resolved_bin.as_deref(),
    );

    let model_info = model_path
        .filter(|p| !p.as_os_str().is_empty())
        .and_then(|p| read_model_info(p).ok());

    let mut cached_report_available = false;
    let mut compatible_key: Option<BenchCacheKey> = None;

    if let Some(m) = model_info.as_ref() {
        let query = BenchCacheQuery::for_environment(
            &state.paths,
            &hardware,
            m,
            &cache_identity,
            Some(&state.bench_io_lock),
        );
        let key = query.cache_key();
        if let Some(cached) = find_cached_tuner_report(state, &hardware, m, &cache_identity) {
            cached_report_available = true;
            if snap.report.is_none() || snap.model_path.as_deref() != Some(m.path.as_str()) {
                snap.report = Some(cached);
                snap.model_path = Some(m.path.clone());
                snap.state = TunerStateKind::Completed;
            }
        } else if snap.model_path.as_deref() != Some(m.path.as_str()) {
            snap.report = None;
            snap.progress = None;
            snap.error = None;
            snap.state = TunerStateKind::Idle;
            snap.model_path = Some(m.path.clone());
        }
        compatible_key = Some(key);
    }
    snap.cached_report_available = cached_report_available;

    let resolved_bench_bin =
        resolve_approved_bench_binary(&state.paths, resolved_bin.as_deref().or(binary_path)).ok();
    let loaded_cp = {
        let _guard = lock_unpoisoned(&state.bench_io_lock);
        state.load_checkpoint_checked()
    };
    snap.checkpoint = loaded_cp.map(|cp| {
        let compatible = compatible_key.as_ref().is_some_and(|k| {
            checkpoint_matches_runtime_env(
                &cp,
                k,
                resolved_bench_bin
                    .as_ref()
                    .map(|approved| approved.as_path()),
            )
        });
        summarize_tuner_checkpoint(&cp, compatible)
    });

    snap
}

#[tauri::command]
async fn get_tuner_status(
    state: tauri::State<'_, AppEngineState>,
    model_path: Option<String>,
) -> Result<TunerRuntimeSnapshot, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let model_buf = validate_optional_model_path(model_path.as_deref())?;
        Ok(build_tuner_status_snapshot(
            &temp_state,
            model_buf.as_deref(),
            None,
        ))
    })
    .await
    .map_err(|err| format!("Failed to read tuner status: {err}"))?
}

fn resolve_tuner_options_for_start(
    state: &AppEngineState,
    model_path: &Path,
    goal: OptimizationGoal,
    start_opts: &TunerStartOptions,
    settings: &EngineSettings,
    time_budget_secs: u64,
) -> TunerOptions {
    let time_budget_explicit = start_opts.time_budget_explicit.unwrap_or_else(|| {
        start_opts
            .time_budget_secs
            .is_some_and(|v| v != DEFAULT_TIME_BUDGET_SECS)
    });
    let mut tuner_opts = TunerOptions {
        goal,
        time_budget_secs,
        time_budget_explicit,
        allow_kv_quality_loss: start_opts.allow_kv_quality_loss.unwrap_or(false),
        force_rerun: start_opts.force_rerun.unwrap_or(false),
        resume: start_opts.resume.unwrap_or(false),
        extended_thermal_test: start_opts.extended_thermal_test.unwrap_or(false),
        repetitions_override: None,
        n_prompt_override: None,
        n_gen_override: None,
        host: settings.host.clone(),
        port: settings.port,
    };

    if tuner_opts.resume {
        let loaded_cp = {
            let _guard = lock_unpoisoned(&state.bench_io_lock);
            state.load_checkpoint_checked()
        };
        if let Some(cp) = loaded_cp
            && let Ok(model) = read_model_info(model_path)
        {
            let server_bin = resolve_active_server_binary(&state.paths, None).ok();
            let probed = server_bin
                .as_deref()
                .and_then(|bin| state.manager.probe_cached(bin).ok());
            let cache_identity =
                state.resolve_bench_cache_identity(server_bin.as_deref(), probed.as_ref());
            let hardware = collect_hardware_for_platform(
                state.platform.as_ref(),
                &state.paths,
                server_bin.as_deref(),
            );
            let base_key = BenchCacheQuery::for_environment(
                &state.paths,
                &hardware,
                &model,
                &cache_identity,
                Some(&state.bench_io_lock),
            )
            .cache_key();
            let bench_bin = resolve_approved_bench_binary(&state.paths, server_bin.as_deref()).ok();
            if checkpoint_matches_runtime_env(
                &cp,
                &base_key,
                bench_bin.as_ref().map(|approved| approved.as_path()),
            ) {
                tuner_opts.goal = cp.options.goal;
                tuner_opts.time_budget_secs = cp
                    .options
                    .time_budget_secs
                    .clamp(MIN_TIME_BUDGET_SECS, MAX_TIME_BUDGET_SECS);
                tuner_opts.time_budget_explicit = cp.options.time_budget_explicit;
                tuner_opts.allow_kv_quality_loss = cp.options.allow_kv_quality_loss;
                tuner_opts.extended_thermal_test = cp.options.extended_thermal_test;
                tuner_opts.repetitions_override = cp.options.repetitions_override;
                tuner_opts.n_prompt_override = cp.options.n_prompt_override;
                tuner_opts.n_gen_override = cp.options.n_gen_override;
            }
        }
    }

    tuner_opts
}

fn run_autotune_from_start_options<F>(
    state: &AppEngineState,
    model_path: &Path,
    goal: OptimizationGoal,
    start_opts: &TunerStartOptions,
    time_budget_secs: u64,
    cancel_flag: Arc<AtomicBool>,
    on_progress: F,
) -> (OptimizationGoal, Result<TunerOutcome, String>)
where
    F: FnMut(TunerProgressEvent),
{
    let settings = state.load_settings_checked();
    let tuner_opts = resolve_tuner_options_for_start(
        state,
        model_path,
        goal,
        start_opts,
        &settings,
        time_budget_secs,
    );
    let effective_goal = tuner_opts.goal;
    let res = run_autotune_worker_core(state, model_path, tuner_opts, cancel_flag, on_progress);
    (effective_goal, res)
}

fn run_autotune_worker_core<F>(
    state: &AppEngineState,
    model_path: &Path,
    options: TunerOptions,
    cancel_flag: Arc<AtomicBool>,
    on_progress: F,
) -> Result<TunerOutcome, String>
where
    F: FnMut(TunerProgressEvent),
{
    let model = read_model_info(model_path).map_err(|e| e.to_string())?;
    let server_bin = resolve_active_server_binary(&state.paths, None).ok();
    let supported_flags = server_bin
        .as_deref()
        .and_then(|b| state.manager.probe_cached(b).ok())
        .map(|p| p.supported_flags);
    let hardware =
        collect_hardware_for_platform(state.platform.as_ref(), &state.paths, server_bin.as_deref());

    run_autotune_with_engine_and_io_lock(
        &state.paths,
        server_bin.as_deref(),
        &hardware,
        &model,
        supported_flags.as_ref(),
        options,
        cancel_flag,
        Some(&state.bench_io_lock),
        on_progress,
    )
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn start_autotune(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
    model_path: String,
    goal: OptimizationGoal,
    options: Option<TunerStartOptions>,
) -> Result<TunerRuntimeSnapshot, String> {
    let temp_state = state.inner().clone();
    let trimmed_model = model_path.trim().to_owned();
    if trimmed_model.is_empty() {
        return Err("Please select a .gguf model file before running Optimize.".to_owned());
    }
    validate_ipc_local_path(Path::new(&trimmed_model), "model_path")?;
    let start_opts = options.unwrap_or_default();
    let time_budget_secs = resolve_tuner_budget_secs(start_opts.time_budget_secs)?;

    let cancel_flag = Arc::new(AtomicBool::new(false));
    {
        let _coord = lock_unpoisoned(&temp_state.engine_lifecycle_coord);
        let mut snap_guard = temp_state
            .tuner
            .snapshot
            .lock()
            .map_err(|_| "tuner state lock poisoned".to_owned())?;
        if snap_guard.state == TunerStateKind::Running {
            return Err("An optimization session is already running.".to_owned());
        }
        *snap_guard = TunerRuntimeSnapshot {
            state: TunerStateKind::Running,
            model_path: Some(trimmed_model.clone()),
            goal: Some(goal),
            progress: None,
            report: None,
            cached_report_available: false,
            checkpoint: None,
            error: None,
        };
        if let Ok(mut cf_guard) = temp_state.tuner.cancel_flag.lock() {
            *cf_guard = Some(Arc::clone(&cancel_flag));
        }
    }

    let initial_snap = temp_state.tuner.snapshot();
    let _ = app_handle.emit("tuner://progress", &initial_snap);
    temp_state
        .web_panel
        .broadcast_engine_status(&temp_state.manager.snapshot());

    let app_for_thread = app_handle.clone();
    temp_state.tuner.mark_worker_started();
    let tuner_for_store = Arc::clone(&temp_state.tuner);

    let worker_handle = std::thread::spawn(move || {
        let mut run_guard = TunerRunGuard::new(
            Arc::clone(&temp_state.tuner),
            Arc::clone(&temp_state.web_panel),
            Arc::clone(&temp_state.manager),
            Some(app_for_thread.clone()),
            Some(trimmed_model.clone()),
            Some(goal),
        );
        let mut stopped_active_engine = false;
        let stop_res = {
            let _coord = lock_unpoisoned(&temp_state.engine_lifecycle_coord);
            let current_engine_status = temp_state.manager.snapshot().status;
            if matches!(
                current_engine_status,
                EngineStatus::Starting
                    | EngineStatus::Running { .. }
                    | EngineStatus::Unhealthy { .. }
            ) {
                Some(temp_state.manager.stop())
            } else {
                None
            }
        };
        if let Some(res) = stop_res {
            if let Err(err) = res {
                if let Ok(mut cf_guard) = temp_state.tuner.cancel_flag.lock() {
                    *cf_guard = None;
                }
                let failed = TunerRuntimeSnapshot {
                    state: TunerStateKind::Failed,
                    model_path: Some(trimmed_model.clone()),
                    goal: Some(goal),
                    progress: None,
                    report: None,
                    cached_report_available: false,
                    checkpoint: None,
                    error: Some(format!(
                        "Could not stop the active inference server before benchmarking: {err}"
                    )),
                };
                if let Ok(mut guard) = temp_state.tuner.snapshot.lock() {
                    *guard = failed.clone();
                }
                let _ = app_for_thread.emit("tuner://finished", &failed);
                temp_state
                    .web_panel
                    .broadcast_engine_status(&temp_state.manager.snapshot());
                run_guard.disarm();
                return;
            }
            stopped_active_engine = true;
            let _ = app_for_thread.emit("engine://status", temp_state.manager.snapshot());
            let _ = app_for_thread.emit(
                "system://safety-updated",
                temp_state.system_guard.snapshot(),
            );
        }

        let (effective_goal, run_result) = run_autotune_from_start_options(
            &temp_state,
            Path::new(&trimmed_model),
            goal,
            &start_opts,
            time_budget_secs,
            Arc::clone(&cancel_flag),
            |ev| {
                if let Ok(mut guard) = temp_state.tuner.snapshot.lock() {
                    guard.progress = Some(ev);
                    let snapshot = guard.clone();
                    let _ = app_for_thread.emit("tuner://progress", &snapshot);
                }
            },
        );

        if let Ok(mut cf_guard) = temp_state.tuner.cancel_flag.lock() {
            *cf_guard = None;
        }

        let final_snapshot = match run_result {
            Ok(TunerOutcome::Completed(mut report)) => {
                if stopped_active_engine {
                    report.warnings.push(
                        "Stopped the running inference server before benchmarking so llama-bench could access full memory."
                            .to_owned(),
                    );
                }
                {
                    let (store, next_id) = {
                        let _guard = lock_unpoisoned(&temp_state.profiles_io_lock);
                        let mut store = temp_state.load_profiles_checked();
                        let active = store.resolve_active_profile_id();
                        let next_id = if speedia_core::profile::is_builtin_profile_id(&active) {
                            builtin_id_for_goal(effective_goal).to_owned()
                        } else {
                            active
                        };
                        store.active_profile_id = next_id.clone();
                        if let Err(err) = temp_state.save_profiles_checked(&store) {
                            tracing::warn!(
                                "Failed to persist active profile after autotune: {err}"
                            );
                        }
                        (store, next_id)
                    };
                    sync_tray_from_state(&temp_state, &store);
                    temp_state
                        .web_panel
                        .broadcast_profile_changed(&next_id, false);
                    let _ = app_for_thread.emit(
                        "profiles://active-changed",
                        ProfileChangedEvent {
                            active_profile_id: next_id,
                            restarted: false,
                        },
                    );
                }
                let is_cached = report.saved_to_cache || !report.budget_exhausted;
                let remaining_cp = if report.budget_exhausted {
                    let loaded_cp = {
                        let _guard = lock_unpoisoned(&temp_state.bench_io_lock);
                        temp_state.load_checkpoint_checked()
                    };
                    loaded_cp.map(|cp| summarize_tuner_checkpoint(&cp, true))
                } else {
                    None
                };
                TunerRuntimeSnapshot {
                    state: TunerStateKind::Completed,
                    model_path: Some(trimmed_model.clone()),
                    goal: Some(effective_goal),
                    progress: temp_state.tuner.snapshot().progress,
                    report: Some(*report),
                    cached_report_available: is_cached,
                    checkpoint: remaining_cp,
                    error: None,
                }
            }
            Ok(TunerOutcome::Cancelled { checkpoint }) => TunerRuntimeSnapshot {
                state: TunerStateKind::Cancelled,
                model_path: Some(trimmed_model.clone()),
                goal: Some(effective_goal),
                progress: temp_state.tuner.snapshot().progress,
                report: None,
                cached_report_available: false,
                checkpoint: Some(summarize_tuner_checkpoint(&checkpoint, true)),
                error: None,
            },
            Err(err_msg) => TunerRuntimeSnapshot {
                state: TunerStateKind::Failed,
                model_path: Some(trimmed_model.clone()),
                goal: Some(effective_goal),
                progress: temp_state.tuner.snapshot().progress,
                report: None,
                cached_report_available: false,
                checkpoint: None,
                error: Some(err_msg),
            },
        };

        if let Ok(mut guard) = temp_state.tuner.snapshot.lock() {
            *guard = final_snapshot.clone();
        }
        let _ = app_for_thread.emit("tuner://finished", &final_snapshot);
        temp_state
            .web_panel
            .broadcast_engine_status(&temp_state.manager.snapshot());
        run_guard.disarm();
    });
    tuner_for_store.store_worker_handle(worker_handle);

    Ok(initial_snap)
}

#[tauri::command]
fn cancel_autotune(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
) -> Result<TunerRuntimeSnapshot, String> {
    state.tuner.cancel();
    let snap = state.tuner.snapshot();
    let _ = app_handle.emit("tuner://progress", &snap);
    Ok(snap)
}

fn clear_tuner_checkpoint_for_state(
    state: &AppEngineState,
) -> Result<TunerRuntimeSnapshot, String> {
    {
        let _guard = lock_unpoisoned(&state.bench_io_lock);
        match TunerCheckpoint::remove_file(&state.paths.tuner_checkpoint_path()) {
            Ok(()) => {}
            Err(CoreError::NewerSchema {
                file_name,
                expected,
                found,
            }) => {
                state.record_quarantine_notice(format_newer_schema_notice(
                    &file_name, &found, &expected,
                ));
            }
            Err(err) => {
                tracing::warn!("Failed to remove tuner checkpoint: {err}");
            }
        }
    }
    if let Ok(mut guard) = state.tuner.snapshot.lock() {
        guard.checkpoint = None;
        if guard.state == TunerStateKind::Cancelled {
            guard.state = TunerStateKind::Idle;
        }
    }
    Ok(state.tuner.snapshot())
}

#[tauri::command]
fn clear_tuner_checkpoint(
    state: tauri::State<'_, AppEngineState>,
) -> Result<TunerRuntimeSnapshot, String> {
    clear_tuner_checkpoint_for_state(&state)
}

fn clear_bench_cache_for_state(state: &AppEngineState) -> Result<TunerRuntimeSnapshot, String> {
    {
        let _guard = lock_unpoisoned(&state.bench_io_lock);
        let mut store = state.load_bench_cache_checked();
        store.clear();
        state.save_bench_cache_checked(&store)?;
    }
    if let Ok(mut guard) = state.tuner.snapshot.lock() {
        guard.cached_report_available = false;
        if guard.report.as_ref().is_some_and(|r| r.from_cache) {
            guard.report = None;
            if guard.state == TunerStateKind::Completed {
                guard.state = TunerStateKind::Idle;
            }
        }
    }
    Ok(state.tuner.snapshot())
}

#[tauri::command]
fn clear_bench_cache(
    state: tauri::State<'_, AppEngineState>,
) -> Result<TunerRuntimeSnapshot, String> {
    clear_bench_cache_for_state(&state)
}

fn normalize_folder_compare_key(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim_end_matches(['\\', '/']);
    if cfg!(windows) {
        trimmed.replace('/', "\\").to_ascii_lowercase()
    } else {
        trimmed.to_owned()
    }
}

fn validate_model_folder_candidate(folder: &Path) -> Result<PathBuf, String> {
    validate_local_scan_path(folder)?;
    validate_ipc_local_path(folder, "model_folder")?;
    let meta = std::fs::symlink_metadata(folder)
        .map_err(|err| format!("Cannot access folder '{}': {err}", folder.display()))?;
    if is_symlink_or_junction(&meta) {
        return Err(
            "Symbolic links and directory junctions cannot be added as model folders.".to_owned(),
        );
    }
    if !meta.is_dir() {
        return Err(format!("'{}' is not a directory.", folder.display()));
    }
    Ok(folder.to_path_buf())
}

/// Persists a validated local model folder in `engine.json` and scans configured folders.
pub fn add_model_folder_for_state(
    state: &AppEngineState,
    folder: &Path,
) -> Result<ModelScanResult, String> {
    let validated = validate_model_folder_candidate(folder)?;
    let new_key = normalize_folder_compare_key(&validated);
    {
        let _guard = lock_unpoisoned(&state.settings_io_lock);
        let mut settings = state.load_settings_checked();
        let already_exists = settings
            .model_folders
            .iter()
            .any(|existing| normalize_folder_compare_key(existing) == new_key);
        if !already_exists {
            if settings.model_folders.len() >= MAX_MODEL_FOLDERS {
                return Err(format!(
                    "You can configure at most {MAX_MODEL_FOLDERS} model folders."
                ));
            }
            settings.model_folders.push(validated);
            state.save_settings_checked(&settings)?;
        }
    }
    let cancel = Arc::new(AtomicBool::new(false));
    scan_models_for_state(state, &cancel)
}

/// Removes an already-configured model folder from `engine.json` (never touching the filesystem
/// with an arbitrary frontend string) and refreshes the scanned model list.
pub fn remove_model_folder_for_state(
    state: &AppEngineState,
    folder: &str,
) -> Result<ModelScanResult, String> {
    let trimmed = folder.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_MODEL_PATH_LEN {
        return Err("Invalid model folder identifier.".to_owned());
    }
    if trimmed.chars().any(char::is_control) {
        return Err("Invalid model folder identifier.".to_owned());
    }
    let target_key = normalize_folder_compare_key(Path::new(trimmed));
    {
        let _guard = lock_unpoisoned(&state.settings_io_lock);
        let mut settings = state.load_settings_checked();
        let before = settings.model_folders.len();
        settings
            .model_folders
            .retain(|existing| normalize_folder_compare_key(existing) != target_key);
        if settings.model_folders.len() != before {
            state.save_settings_checked(&settings)?;
        }
    }
    let cancel = Arc::new(AtomicBool::new(false));
    scan_models_for_state(state, &cancel)
}

/// Scans all configured model folders under D14 limits, reusing `model_scan_cache.json`
/// for unchanged files and resolving live memory fit + D15 benchmark/estimated performance.
pub fn scan_models_for_state(
    state: &AppEngineState,
    cancel: &AtomicBool,
) -> Result<ModelScanResult, String> {
    let settings = state.load_settings_checked();
    let folders = settings.model_folders;

    let resolved_bin = resolve_active_server_binary(&state.paths, None).ok();
    let probed = resolved_bin
        .as_deref()
        .and_then(|bin| state.manager.probe_cached(bin).ok());
    let cache_identity =
        state.resolve_bench_cache_identity(resolved_bin.as_deref(), probed.as_ref());
    let hardware = collect_hardware_for_platform(
        state.platform.as_ref(),
        &state.paths,
        resolved_bin.as_deref(),
    );

    let bench_cache = {
        let _guard = lock_unpoisoned(&state.bench_io_lock);
        state.load_bench_cache_checked()
    };

    let mut scan_cache = {
        let _guard = lock_unpoisoned(&state.models_io_lock);
        state.load_model_scan_cache_checked()
    };

    let options = ModelScanOptions {
        engine_version: cache_identity.engine_version,
        engine_backends: cache_identity.engine_backends,
        ..ModelScanOptions::default()
    };

    let result = scan_model_folders(
        &folders,
        &hardware,
        &bench_cache,
        &mut scan_cache,
        &options,
        cancel,
    );

    if !result.cancelled {
        let _guard = lock_unpoisoned(&state.models_io_lock);
        if let Err(err) = state.save_model_scan_cache_checked(&scan_cache) {
            tracing::warn!("Failed to persist model_scan_cache.json: {err}");
        }
    }

    Ok(result)
}

fn begin_new_model_scan_token(state: &AppEngineState) -> Arc<AtomicBool> {
    let next = Arc::new(AtomicBool::new(false));
    let mut guard = lock_unpoisoned(&state.scan_cancel);
    if let Some(prev) = guard.replace(Arc::clone(&next)) {
        prev.store(true, Ordering::Relaxed);
    }
    next
}

#[tauri::command]
async fn add_model_folder(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppEngineState>,
) -> Result<Option<ModelScanResult>, String> {
    let temp_state = state.inner().clone();
    let lang = *lock_unpoisoned(&state.ui_language);
    let title = match lang {
        TrayLanguage::Es => "Seleccionar carpeta de modelos GGUF",
        TrayLanguage::En => "Select GGUF Models Folder",
    };
    tauri::async_runtime::spawn_blocking(move || {
        let Some(selected) = app_handle
            .dialog()
            .file()
            .set_title(title)
            .blocking_pick_folder()
        else {
            return Ok(None);
        };
        let path = selected
            .into_path()
            .map_err(|err| format!("Unsupported folder path returned by dialog: {err}"))?;
        add_model_folder_for_state(&temp_state, &path).map(Some)
    })
    .await
    .map_err(|err| format!("Add model folder task failed: {err}"))?
}

#[tauri::command]
async fn remove_model_folder(
    state: tauri::State<'_, AppEngineState>,
    folder: String,
) -> Result<ModelScanResult, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        remove_model_folder_for_state(&temp_state, &folder)
    })
    .await
    .map_err(|err| format!("Remove model folder task failed: {err}"))?
}

#[tauri::command]
async fn scan_models(state: tauri::State<'_, AppEngineState>) -> Result<ModelScanResult, String> {
    let temp_state = state.inner().clone();
    let cancel = begin_new_model_scan_token(&temp_state);
    tauri::async_runtime::spawn_blocking(move || scan_models_for_state(&temp_state, &cancel))
        .await
        .map_err(|err| format!("Model scan task failed: {err}"))?
}

#[tauri::command]
async fn list_models(state: tauri::State<'_, AppEngineState>) -> Result<ModelScanResult, String> {
    let temp_state = state.inner().clone();
    let cancel = begin_new_model_scan_token(&temp_state);
    tauri::async_runtime::spawn_blocking(move || scan_models_for_state(&temp_state, &cancel))
        .await
        .map_err(|err| format!("Model list task failed: {err}"))?
}

#[tauri::command]
fn set_telemetry_panel_visible(
    state: tauri::State<'_, AppEngineState>,
    visible: bool,
) -> TelemetrySnapshot {
    state.telemetry.set_panel_visible(visible)
}

#[tauri::command]
fn get_telemetry_snapshot(state: tauri::State<'_, AppEngineState>) -> TelemetrySnapshot {
    state.telemetry.snapshot()
}

/// Persists web panel enablement and optional fixed port (NEVER the secret token) and starts/stops the server.
///
/// Rejects fixed ports that collide with configured engine ports and rolls back the running
/// server state if persisting `engine.json` fails (SPD-08).
pub fn configure_web_panel_for_state(
    state: &AppEngineState,
    enabled: bool,
    port: Option<u16>,
) -> Result<WebPanelStatusSnapshot, String> {
    if port == Some(0) {
        return Err(
            "Web panel port must be between 1 and 65535 (or empty for automatic port).".to_owned(),
        );
    }

    if enabled && let Some(fixed_port) = port {
        let current = state.load_settings_synchronized();
        if fixed_port == current.port || fixed_port == current.ollama_port {
            return Err(format!(
                "Web panel port {fixed_port} conflicts with a configured engine port (llama.cpp: {}, Ollama: {}). Choose a different port.",
                current.port, current.ollama_port
            ));
        }
    }

    let prev = state.web_panel.snapshot();
    let snap = if enabled {
        state.web_panel.start(state.clone(), port)?
    } else {
        state.web_panel.stop()
    };

    let persist_res = {
        let _guard = lock_unpoisoned(&state.settings_io_lock);
        let mut settings = state.load_settings_checked();
        settings.web_panel_enabled = enabled;
        settings.web_panel_port = port;
        state.save_settings_checked(&settings)
    };

    if let Err(err) = persist_res {
        // Roll back runtime web panel state so it stays consistent with disk.
        if prev.running {
            let _ = state.web_panel.start(state.clone(), prev.configured_port);
        } else {
            let _ = state.web_panel.stop();
        }
        return Err(err);
    }

    Ok(snap)
}

#[tauri::command]
fn get_web_panel_status(state: tauri::State<'_, AppEngineState>) -> WebPanelStatusSnapshot {
    state.web_panel.snapshot()
}

#[tauri::command]
async fn configure_web_panel(
    state: tauri::State<'_, AppEngineState>,
    enabled: bool,
    port: Option<u16>,
) -> Result<WebPanelStatusSnapshot, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        configure_web_panel_for_state(&temp_state, enabled, port)
    })
    .await
    .map_err(|err| format!("Web panel configuration task failed: {err}"))?
}

#[tauri::command]
fn generate_web_panel_link(
    state: tauri::State<'_, AppEngineState>,
) -> Result<WebPanelStatusSnapshot, String> {
    state.web_panel.generate_access_link()
}

#[tauri::command]
fn generate_web_panel_chat_link(state: tauri::State<'_, AppEngineState>) -> Result<String, String> {
    state.web_panel.generate_chat_link()
}

#[tauri::command]
fn rotate_web_panel_token(
    state: tauri::State<'_, AppEngineState>,
) -> Result<WebPanelStatusSnapshot, String> {
    state.web_panel.rotate_token()
}

#[tauri::command]
fn get_onboarding_completed(state: tauri::State<'_, AppEngineState>) -> bool {
    state.load_settings_checked().onboarding_completed
}

#[tauri::command]
async fn set_onboarding_completed(
    state: tauri::State<'_, AppEngineState>,
    completed: bool,
) -> Result<bool, String> {
    let temp_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = lock_unpoisoned(&temp_state.settings_io_lock);
        let mut settings = temp_state.load_settings_checked();
        settings.onboarding_completed = completed;
        temp_state.save_settings_checked(&settings)?;
        Ok(completed)
    })
    .await
    .map_err(|err| format!("Failed to update onboarding status: {err}"))?
}

fn show_fatal_startup_error(title: &str, message: &str) {
    tracing::error!("{title}: {message}");
    eprintln!("{title}: {message}");

    // Note (H5-11): On Linux/macOS there is currently no pre-window native modal dialog without
    // adding a new dependency or invoking `osascript`; fatal startup errors are logged to tracing
    // and stderr. Tracked in `docs/audit/BACKLOG_AUDITORIA.md`.
    #[cfg(target_os = "windows")]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::UI::WindowsAndMessaging::{
            MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MessageBoxW,
        };
        use windows::core::PCWSTR;

        let title_wide: Vec<u16> = OsStr::new(title)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let body_wide: Vec<u16> = OsStr::new(message)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: `title_wide` and `body_wide` are NUL-terminated UTF-16 buffers valid for the duration of the modal dialog.
        unsafe {
            let _ = MessageBoxW(
                None,
                PCWSTR(body_wide.as_ptr()),
                PCWSTR(title_wide.as_ptr()),
                MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
            );
        }
    }
}

fn prepare_startup_state_with_hooks<FResolve, FEnsure, FNotify>(
    resolve_paths: FResolve,
    ensure_dirs_with_warnings: FEnsure,
    platform: Arc<dyn Platform>,
    mut notify_fatal: FNotify,
) -> Option<AppEngineState>
where
    FResolve: FnOnce() -> Result<SpeediaPaths, EngineError>,
    FEnsure: FnOnce(&SpeediaPaths) -> Result<Vec<String>, EngineError>,
    FNotify: FnMut(&str, &str),
{
    let paths = match resolve_paths() {
        Ok(paths) => paths,
        Err(err) => {
            let msg =
                format!("SpeedIA could not locate a safe per-user data directory.\n\nCause: {err}");
            notify_fatal("SpeedIA — Startup Error", &msg);
            return None;
        }
    };
    let dir_warnings = match ensure_dirs_with_warnings(&paths) {
        Ok(warnings) => warnings,
        Err(err) => {
            let msg =
                format!("SpeedIA could not create or write to its data directory.\n\nCause: {err}");
            notify_fatal("SpeedIA — Startup Error", &msg);
            return None;
        }
    };
    Some(AppEngineState::with_platform_and_dir_warnings(
        paths,
        platform,
        dir_warnings,
    ))
}

/// Launches the SpeedIA Tauri desktop runtime.
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .try_init();

    let platform: Arc<dyn Platform> = Arc::from(current_platform());
    let Some(state) = prepare_startup_state_with_hooks(
        SpeediaPaths::resolve,
        SpeediaPaths::ensure_dirs_with_warnings,
        platform,
        show_fatal_startup_error,
    ) else {
        std::process::exit(1);
    };

    // Clean-room single-instance exclusion (replaces tauri-plugin-single-instance to eliminate
    // `zbus` / `RUSTSEC-2026-0724`). Distinct namespace from `EngineManager`'s InstanceLock.
    let _app_lock = match speedia_platform::InstanceLock::try_acquire_app(&state.paths.config_dir) {
        Ok(lock) => lock,
        Err(speedia_platform::PlatformError::InstanceAlreadyRunning(_)) => {
            let _ = speedia_platform::write_app_focus_signal(
                &state.paths.app_focus_signal_path(),
                now_unix_ms(),
            );
            tracing::info!("SpeedIA is already running; requested focus on existing window.");
            return;
        }
        Err(err) => {
            let msg =
                format!("SpeedIA could not acquire its single-instance lock.\n\nCause: {err}");
            show_fatal_startup_error("SpeedIA — Startup Error", &msg);
            std::process::exit(1);
        }
    };
    let focus_signal_path = state.paths.app_focus_signal_path();
    let _ = speedia_platform::take_app_focus_signal(&focus_signal_path);

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(state)
        .setup(move |app| {
            let state = app.state::<AppEngineState>();
            *lock_unpoisoned(&state.app_handle) = Some(app.handle().clone());

            let focus_handle = app.handle().clone();
            let focus_exiting = Arc::clone(&state.exiting);
            let focus_path = focus_signal_path.clone();
            let _ = std::thread::Builder::new()
                .name("speedia-focus-watcher".to_owned())
                .spawn(move || {
                    while !focus_exiting.load(Ordering::SeqCst) {
                        if speedia_platform::take_app_focus_signal(&focus_path)
                            && let Some(window) = focus_handle.get_webview_window("main")
                        {
                            let _ = window.unminimize();
                            let _ = window.show();
                            let _ = window.set_focus();
                        }
                        std::thread::sleep(Duration::from_millis(250));
                    }
                });

            let startup_recovery = state.system_guard.recover_on_startup();
            if startup_recovery.found_pending_entries {
                if startup_recovery.recovered {
                    tracing::warn!(
                        "Recovered {} system setting(s) after unexpected previous shutdown",
                        startup_recovery.restored_actions.len()
                    );
                } else {
                    tracing::warn!(
                        "Detected pending restore journal entries (remaining={})",
                        startup_recovery.remaining_entries
                    );
                }
            }

            if state.platform.supports_tray() {
                let initial_store = state.load_profiles_checked();
                let initial_active = initial_store.resolve_active_profile_id();
                let initial_entries = tray_entries_from_store(&initial_store);
                match tray::setup_tray(
                    app,
                    Arc::clone(&state.exiting),
                    initial_active,
                    initial_entries,
                ) {
                    Ok(controller) => {
                        if let Ok(mut tray_guard) = state.tray.lock() {
                            *tray_guard = Some(controller);
                        }
                    }
                    Err(err) => {
                        tracing::warn!("Could not initialize system tray icon: {err}");
                    }
                }
            }

            let status_handle = app.handle().clone();
            let guard_for_status = Arc::clone(&state.system_guard);
            let manager_for_status = Arc::clone(&state.manager);
            let telemetry_for_status = Arc::clone(&state.telemetry);
            let web_panel_for_status = Arc::clone(&state.web_panel);
            let exiting_for_status = Arc::clone(&state.exiting);
            let tray_for_status = Arc::clone(&state.tray);

            state.manager.set_status_listener(Arc::new(move |snapshot| {
                if exiting_for_status.load(Ordering::SeqCst) {
                    return;
                }
                telemetry_for_status.set_engine_active(is_engine_status_active(&snapshot.status));
                web_panel_for_status.broadcast_engine_status(snapshot);
                let _ = status_handle.emit("engine://status", snapshot);
                let _ = status_handle.emit("system://safety-updated", guard_for_status.snapshot());

                let tray_clone = tray_for_status
                    .lock()
                    .ok()
                    .and_then(|g| g.as_ref().cloned());
                if let Some(tray) = tray_clone {
                    let mgr = Arc::clone(&manager_for_status);
                    let guard = Arc::clone(&guard_for_status);
                    let exiting = Arc::clone(&exiting_for_status);
                    tauri::async_runtime::spawn_blocking(move || {
                        if !exiting.load(Ordering::SeqCst) {
                            let modified_plan = guard.active_modified_power_plan_name();
                            tray.sync(&mgr.snapshot().status, modified_plan.as_deref());
                        }
                    });
                }
            }));

            let web_panel_for_telemetry = Arc::clone(&state.web_panel);
            let exiting_for_web_telemetry = Arc::clone(&state.exiting);
            state.telemetry.set_web_listener(Arc::new(move |sample| {
                if !exiting_for_web_telemetry.load(Ordering::SeqCst) {
                    web_panel_for_telemetry.broadcast_telemetry(sample);
                }
            }));

            let telemetry_handle = app.handle().clone();
            let tray_for_telemetry = Arc::clone(&state.tray);
            let guard_for_telemetry = Arc::clone(&state.system_guard);
            let exiting_for_telemetry = Arc::clone(&state.exiting);
            state
                .telemetry
                .set_listener(Arc::new(move |sample, panel_visible| {
                    if exiting_for_telemetry.load(Ordering::SeqCst) {
                        return;
                    }
                    if panel_visible {
                        let _ = telemetry_handle.emit("telemetry://sample", sample);
                    }
                    if is_engine_status_active(&sample.engine_status) {
                        let tray_clone = tray_for_telemetry
                            .lock()
                            .ok()
                            .and_then(|g| g.as_ref().cloned());
                        if let Some(tray) = tray_clone {
                            let status = sample.engine_status.clone();
                            let summary = TrayTelemetrySummary {
                                tokens_per_sec: sample.tokens_per_sec.as_option().copied(),
                                ram_used_bytes: sample
                                    .engine_ram_bytes
                                    .or_else(|| sample.system_ram_used_bytes.as_option().copied()),
                            };
                            let guard = Arc::clone(&guard_for_telemetry);
                            let exiting = Arc::clone(&exiting_for_telemetry);
                            tauri::async_runtime::spawn_blocking(move || {
                                if !exiting.load(Ordering::SeqCst) {
                                    let modified_plan = guard.active_modified_power_plan_name();
                                    tray.update_telemetry(
                                        &status,
                                        Some(summary),
                                        modified_plan.as_deref(),
                                    );
                                }
                            });
                        }
                    }
                }));

            let log_handle = app.handle().clone();
            let web_panel_for_logs = Arc::clone(&state.web_panel);
            state.manager.set_log_listener(Arc::new(move |entry| {
                web_panel_for_logs.broadcast_log(entry);
                let _ = log_handle.emit("engine://log", entry);
            }));

            let startup_settings = state.load_settings_checked();
            if startup_settings.web_panel_enabled
                && let Err(err) = state
                    .web_panel
                    .start(state.inner().clone(), startup_settings.web_panel_port)
            {
                tracing::warn!("Could not start local web panel on startup: {err}");
            }

            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event
                && window.label() == "main"
            {
                let state = window.state::<AppEngineState>();
                let status = state.manager.snapshot().status;
                let engine_active = matches!(
                    status,
                    EngineStatus::Starting
                        | EngineStatus::Running { .. }
                        | EngineStatus::Unhealthy { .. }
                );
                let is_active = engine_active || state.tuner.is_running();
                let has_tray = state.tray.lock().ok().is_some_and(|g| g.is_some());
                if has_tray && !state.exiting.load(Ordering::SeqCst) && is_active {
                    api.prevent_close();
                    state.telemetry.set_panel_visible(false);
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_app_info,
            detect_hardware,
            export_hw_profile_v1,
            get_model_size_recommendation,
            plan_model,
            pick_model_file,
            list_engines,
            set_engine_kind,
            set_engine_require_api_key,
            get_active_engine_api_key,
            get_ollama_status,
            pick_ollama_binary,
            clear_ollama_binary,
            select_engine,
            pick_custom_engine_binary,
            clear_custom_engine_path,
            fetch_llama_releases,
            download_llama_release,
            accept_managed_engine,
            probe_engine,
            preview_engine_command,
            preview_ollama_command,
            start_engine,
            start_ollama_engine,
            stop_engine,
            restart_engine,
            get_engine_status,
            get_engine_logs,
            clear_engine_logs,
            get_system_safety_status,
            update_system_safety_settings,
            run_startup_recovery,
            dismiss_recovery_notice,
            get_quarantine_notices,
            dismiss_quarantine_notices,
            clear_dry_run_log,
            set_ui_language,
            get_param_catalog,
            list_profiles,
            set_active_profile,
            save_custom_profile,
            delete_custom_profile,
            export_profile_json,
            import_profile_json,
            launch_with_profile,
            get_tuner_status,
            start_autotune,
            cancel_autotune,
            clear_tuner_checkpoint,
            clear_bench_cache,
            add_model_folder,
            remove_model_folder,
            scan_models,
            list_models,
            set_telemetry_panel_visible,
            get_telemetry_snapshot,
            get_web_panel_status,
            configure_web_panel,
            generate_web_panel_link,
            generate_web_panel_chat_link,
            rotate_web_panel_token,
            get_onboarding_completed,
            set_onboarding_completed
        ])
        .build(tauri::generate_context!());

    let app = match app {
        Ok(app) => app,
        Err(err) => {
            show_fatal_startup_error(
                "SpeedIA — Startup Error",
                &format!("SpeedIA failed to initialize its application window.\n\nCause: {err}"),
            );
            std::process::exit(1);
        }
    };

    app.run(|app_handle, event| {
        if let tauri::RunEvent::Exit = event {
            let state = app_handle.state::<AppEngineState>();
            state.exiting.store(true, Ordering::SeqCst);
            state.web_panel.shutdown();
            state.telemetry.shutdown();
            state.tuner.cancel();
            state.tuner.join_with_timeout(Duration::from_secs(3));
            let _ = state.manager.stop();
            let _ = state.system_guard.restore_all();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use speedia_engine::EngineStatus;

    #[test]
    fn app_info_matches_core_and_platform() {
        let info = build_app_info();
        assert_eq!(info.name, "SpeedIA");
        assert!(!info.version.is_empty());
        assert!(!info.platform.is_empty());
    }

    #[test]
    fn collect_hardware_and_plan_fixture_succeeds() {
        let hw = collect_hardware_fingerprint();
        hw.validate().expect("valid hardware schema");

        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("tests")
            .join("fixtures")
            .join("small_3b_q4_k_m.gguf");
        let resp = plan_model_for_path(&fixture, Some(4096), Some(KvCacheType::F16))
            .expect("plan fixture");
        assert_eq!(resp.model.metadata.architecture, "llama");
        assert_eq!(resp.plan.target_ctx, 4096);
    }

    #[test]
    fn plan_missing_model_returns_friendly_error() {
        let missing = PathBuf::from("nonexistent_model_file_12345.gguf");
        assert!(plan_model_for_path(&missing, None, None).is_err());
    }

    #[test]
    fn engine_state_previews_command_and_reports_stopped_by_default() {
        let root = std::env::temp_dir().join(format!("speedia_tauri_test_{}", std::process::id()));
        let paths = SpeediaPaths::from_base_dir(&root);
        let state = AppEngineState::with_platform(
            paths,
            Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
        );

        assert_eq!(state.manager.snapshot().status, EngineStatus::Stopped);

        let cfg = EngineConfig::new("models/tiny.gguf");
        let preview = preview_command_for_state(&state, None, &cfg).expect("preview command");
        assert!(preview.args.iter().any(|a| a == "models/tiny.gguf"));
        assert!(preview.args.iter().any(|a| a == "127.0.0.1"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn app_state_recovers_orphaned_power_plan_on_startup() {
        let root =
            std::env::temp_dir().join(format!("speedia_tauri_recovery_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        paths.ensure_dirs().expect("ensure dirs");

        let platform = Arc::new(speedia_platform::MockPlatform::windows_with_high_performance());
        platform.add_running_pid(54321, ProcessPriority::Normal);

        let prior_state = AppEngineState::with_platform(paths.clone(), platform.clone());
        prior_state
            .system_guard
            .apply_for_engine(54321, &SystemTuningOptions::default());
        assert_eq!(
            platform.active_plan().map(|p| p.id).as_deref(),
            Some("8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c")
        );
        // Snapshot the active journal before Drop runs, then simulate a process crash where Drop did not execute.
        let crashed_journal =
            std::fs::read_to_string(paths.restore_journal_path()).expect("read active journal");
        drop(prior_state);
        platform.remove_running_pid(54321);
        platform.set_active_plan_direct("8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c");
        std::fs::write(paths.restore_journal_path(), crashed_journal)
            .expect("restore crashed journal");

        let reopened_state = AppEngineState::with_platform(paths.clone(), platform.clone());
        let report = reopened_state.system_guard.recover_on_startup();
        assert!(report.found_pending_entries);
        assert!(report.recovered);
        assert_eq!(
            platform.active_plan().map(|p| p.id).as_deref(),
            Some("381b4222-f694-41f0-9685-ff5bb260df2e")
        );
        assert!(!paths.restore_journal_path().exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn param_catalog_and_profile_lifecycle_round_trip() {
        let root = std::env::temp_dir().join(format!(
            "speedia_tauri_profiles_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        let state = AppEngineState::with_platform(
            paths.clone(),
            Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
        );

        let catalog = ParamCatalog::default_catalog();
        assert_eq!(catalog.advanced_parameters().len(), 16);

        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("tests")
            .join("fixtures")
            .join("small_3b_q4_k_m.gguf");

        let catalog_res = build_profile_catalog_for_state(&state, Some(&fixture), None)
            .expect("build profile catalog");
        assert_eq!(
            catalog_res.active_profile_id,
            speedia_core::profile::BUILTIN_PROFILE_FAST_ID
        );
        assert_eq!(catalog_res.profiles.len(), 3);

        let fast_cfg = catalog_res.profiles[0]
            .profile
            .config_for_model(&fixture.to_string_lossy());
        let preview = preview_command_for_state(&state, None, &fast_cfg).expect("preview");
        assert_eq!(preview.command_line, format_command_line(&preview.args));

        let export_path = root.join("exported_fast.json");
        catalog_res.profiles[0]
            .profile
            .export_to_path(&export_path)
            .expect("export profile");

        let imported = Profile::import_from_path(&export_path).expect("import profile");
        assert_eq!(imported.config.model_path, "");

        let mut store = ProfileStore::load_from_path(&paths.profiles_path()).expect("load store");
        let custom_id = store.import_profile(imported).expect("store import");
        store.save_to_path(&paths.profiles_path()).expect("save");

        let updated_res = build_profile_catalog_for_state(&state, Some(&fixture), None)
            .expect("reload profile catalog");
        assert_eq!(updated_res.profiles.len(), 4);
        assert!(
            updated_res
                .profiles
                .iter()
                .any(|p| p.profile.id == custom_id)
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn build_profile_catalog_hydrates_builtin_profiles_from_bench_cache() {
        let root =
            std::env::temp_dir().join(format!("speedia_tauri_bench_cache_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        paths.ensure_dirs().expect("ensure dirs");
        let state = AppEngineState::with_platform(
            paths.clone(),
            Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
        );

        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("tests")
            .join("fixtures")
            .join("small_3b_q4_k_m.gguf");
        let model = read_model_info(&fixture).expect("read fixture model");
        let hw = collect_hardware_for_platform(state.platform.as_ref(), &state.paths, None);

        let key = BenchCacheKey::build(&model, None, &hw, false);
        let mut fast_cfg = EngineConfig::new(fixture.to_string_lossy().into_owned());
        fast_cfg.threads = Some(5);
        fast_cfg.batch_size = Some(512);
        let best_meas = speedia_core::tuner::BenchMeasurement {
            pp_tokens_per_sec: 222.5,
            tg_tokens_per_sec: 48.2,
            pp_samples: vec![222.5],
            tg_samples: vec![48.2],
            repetitions: 3,
            n_prompt: 512,
            n_gen: 128,
            warmup_discarded: true,
            elapsed_ms: 1000,
            throttling_detected: false,
            build_number: Some(13091),
            build_commit: None,
            backends: None,
        };
        let tuned_profiles = speedia_core::tuner::generate_three_profiles(
            &hw,
            &model,
            None,
            None,
            &fast_cfg,
            &best_meas,
            &[],
        );
        let report = TunerReport {
            schema: speedia_core::tuner::TUNER_REPORT_SCHEMA_V2.to_owned(),
            cache_key: key.clone(),
            cache_key_digest: key.digest(),
            from_cache: false,
            completed: true,
            budget_exhausted: false,
            steps_done: None,
            steps_total: None,
            saved_to_cache: true,
            selected_goal: OptimizationGoal::Fast,
            model_name: "Llama-3.2-3B".to_owned(),
            quantization: "Q4_K_M".to_owned(),
            engine_version: None,
            power_state: hw.power.as_option().copied(),
            extended_thermal_test: false,
            throttling_detected: false,
            elapsed_ms: 1000,
            defaults_config: None,
            defaults_pp_tps: None,
            defaults_tg_tps: None,
            baseline_config: fast_cfg.clone(),
            baseline_pp_tps: 180.0,
            baseline_tg_tps: 35.0,
            chosen_config: fast_cfg,
            chosen_pp_tps: 222.5,
            chosen_tg_tps: 48.2,
            tg_improvement_percent: 37.7,
            pp_improvement_percent: 23.6,
            tg_delta_vs_defaults_percent: None,
            pp_delta_vs_defaults_percent: None,
            tg_delta_vs_heuristic_percent: 37.7,
            pp_delta_vs_heuristic_percent: 23.6,
            defaults_were_already_best: false,
            heuristic_was_already_best: false,
            profiles: tuned_profiles,
            trials: Vec::new(),
            alternatives: Vec::new(),
            warnings: Vec::new(),
        };

        let mut cache_store = BenchCacheStore::new();
        cache_store.upsert(key, report);
        cache_store
            .save_to_path(&paths.bench_cache_path())
            .expect("save bench cache");

        let catalog_res = build_profile_catalog_for_state(&state, Some(&fixture), None)
            .expect("catalog hydrates from bench cache");
        let fast = &catalog_res.profiles[0].profile;
        assert_eq!(fast.config.threads, Some(5));
        assert_eq!(fast.config.batch_size, Some(512));
        assert_eq!(
            fast.bench_result.as_ref().map(|b| b.tg_tokens_per_sec),
            Some(48.2)
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_release_asset_rejects_traversal_and_resolves_only_catalog_entries() {
        let digest = "a".repeat(64);
        let catalog = ReleaseCatalog {
            tag: "b13090".to_owned(),
            published_at: None,
            prerelease: true,
            os: TargetOs::Windows,
            arch: TargetArch::X86_64,
            assets: vec![ReleaseAssetOption {
                tag: "b13090".to_owned(),
                published_at: None,
                prerelease: true,
                asset_name: "llama-b13090-bin-win-vulkan-x64.zip".to_owned(),
                backend: speedia_engine::EngineBackend::Vulkan,
                backend_detail: "vulkan".to_owned(),
                size_bytes: 123_456,
                sha256: Some(digest),
                download_url: "https://github.com/ggml-org/llama.cpp/releases/download/b13090/llama-b13090-bin-win-vulkan-x64.zip".to_owned(),
                companion_asset: None,
            }],
        };

        assert!(
            resolve_release_asset_from_catalog(
                &catalog,
                "b13090",
                "llama-b13090-bin-win-vulkan-x64.zip"
            )
            .is_ok()
        );
        assert!(matches!(
            resolve_release_asset_from_catalog(&catalog, "b13090", "../evil.bat"),
            Err(EngineError::VerificationFailed(_))
        ));
        assert!(matches!(
            resolve_release_asset_from_catalog(
                &catalog,
                "b99999",
                "llama-b13090-bin-win-vulkan-x64.zip"
            ),
            Err(EngineError::NotFound { .. })
        ));
        assert!(matches!(
            resolve_release_asset_from_catalog(&catalog, "b13090", "other.zip"),
            Err(EngineError::NotFound { .. })
        ));
    }

    #[test]
    fn start_engine_does_not_persist_unvalidated_host_to_engine_json() {
        let root = std::env::temp_dir().join(format!("speedia_h2_02_host_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        paths.ensure_dirs().expect("ensure dirs");

        let valid_name = if cfg!(target_os = "windows") {
            "llama-server.exe"
        } else {
            "llama-server"
        };
        let fake_bin = root.join(valid_name);
        std::fs::write(&fake_bin, b"dummy").expect("write dummy bin");

        let init_settings = EngineSettings {
            custom_binary_path: Some(fake_bin.clone()),
            selected_engine_id: Some("custom:user".to_owned()),
            ..EngineSettings::default()
        };
        save_settings(&paths, &init_settings).expect("save init settings");

        let state = AppEngineState::with_platform(
            paths.clone(),
            Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
        );

        let mut bad_cfg = EngineConfig::new("model.gguf");
        bad_cfg.host = "0.0.0.0".to_owned();

        let res = start_engine_blocking(&state, bad_cfg, LifecycleOptions::default(), None);
        assert!(res.is_err());

        let saved = speedia_engine::load_settings(&paths).expect("load settings");
        assert_eq!(
            saved.host, "127.0.0.1",
            "unvalidated host must never be persisted to engine.json"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn validate_profile_export_path_and_model_path_reject_unc_and_internal_dirs() {
        let root = std::env::temp_dir().join(format!("speedia_h2_02_exp_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        paths.ensure_dirs().expect("ensure dirs");

        // UNC paths rejected everywhere
        assert!(
            plan_model_for_path(Path::new(r"\\attacker\share\model.gguf"), None, None).is_err()
        );
        assert!(
            validate_profile_export_path(&paths, Path::new(r"\\attacker\share\p.json")).is_err()
        );

        // Non-.json export destination rejected
        assert!(validate_profile_export_path(&paths, &root.join("evil.bat")).is_err());

        // Writing inside SpeedIA internal directories rejected
        assert!(
            validate_profile_export_path(&paths, &paths.config_dir.join("installed_engines.json"))
                .is_err()
        );
        assert!(validate_profile_export_path(&paths, &paths.engines_dir.join("p.json")).is_err());
        assert!(
            validate_profile_export_path(&paths, &paths.cache_dir.join("../config/engine.json"))
                .is_err()
        );

        // External .json destination accepted
        let external = std::env::temp_dir().join("speedia_exported_profile_test.json");
        assert!(validate_profile_export_path(&paths, &external).is_ok());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn unaccepted_selected_managed_binary_is_never_probed_by_catalog_or_preview() {
        let root = std::env::temp_dir().join(format!("speedia_h02_tauri_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        paths.ensure_dirs().expect("ensure dirs");

        let install_dir = paths.engines_dir.join("llama.cpp").join("b13090-cpu");
        std::fs::create_dir_all(&install_dir).expect("create install dir");
        let bin = install_dir.join(server_exe_name());
        std::fs::write(&bin, b"not-even-executable").expect("write dummy");

        let manifest = speedia_engine::InstalledEngineManifest {
            schema: speedia_engine::INSTALLED_ENGINES_SCHEMA_V1.to_owned(),
            entries: vec![InstalledEngineEntry {
                id: "managed:b13090-cpu".to_owned(),
                tag: "b13090".to_owned(),
                backend: speedia_engine::EngineBackend::Cpu,
                backend_detail: "cpu".to_owned(),
                asset_name: "llama-b13090-bin-win-cpu-x64.zip".to_owned(),
                install_dir,
                binary_path: bin.clone(),
                sha256: "a".repeat(64),
                sha256_verified: true,
                companion_asset_name: None,
                companion_sha256: None,
                size_bytes: 19,
                accepted_by_user: false,
                installed_at_unix: 1,
            }],
        };
        speedia_engine::save_installed_manifest(&paths, &manifest).expect("save manifest");

        let settings = EngineSettings {
            selected_engine_id: Some("managed:b13090-cpu".to_owned()),
            ..EngineSettings::default()
        };
        save_settings(&paths, &settings).expect("save settings");

        let state = AppEngineState::with_platform(
            paths,
            Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
        );

        // Preview, profile catalog, and tuner status must succeed via fallback WITHOUT probing `bin`.
        let cfg = EngineConfig::new("models/demo.gguf");
        let preview =
            preview_command_for_state(&state, Some(&bin), &cfg).expect("preview falls back safely");
        assert_eq!(preview.args[0], server_exe_name());

        let catalog =
            build_profile_catalog_for_state(&state, None, Some(&bin)).expect("catalog succeeds");
        assert!(catalog.supported_flags.is_none());

        let tuner_snap = build_tuner_status_snapshot(&state, None, Some(&bin));
        assert_eq!(tuner_snap.state, TunerStateKind::Idle);

        // Direct probe_cached on the unaccepted binary must fail with NotAccepted.
        assert!(matches!(
            state.manager.probe_cached(&bin),
            Err(EngineError::NotAccepted { .. })
        ));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn corrupt_state_files_are_quarantined_without_blocking_builtin_profiles() {
        let root = std::env::temp_dir().join(format!("speedia_h3_08_tauri_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        paths.ensure_dirs().expect("ensure dirs");

        // Write corrupt engine.json, profiles.json, bench_cache.json, and tuner_checkpoint.json.
        std::fs::write(paths.engine_settings_path(), "{ invalid json").expect("corrupt settings");
        std::fs::write(paths.profiles_path(), "{ \"schema\": \"broken\" }")
            .expect("corrupt profiles");
        std::fs::write(paths.bench_cache_path(), "{ \"schema\": \"broken\" }")
            .expect("corrupt bench cache");
        std::fs::write(paths.tuner_checkpoint_path(), "{ invalid checkpoint")
            .expect("corrupt tuner checkpoint");

        let state = AppEngineState::with_platform(
            paths.clone(),
            Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
        );

        // Built-in profiles still load cleanly instead of failing.
        let catalog = build_profile_catalog_for_state(&state, None, None)
            .expect("built-in profiles work even after corrupt profiles.json");
        assert_eq!(catalog.profiles.len(), 3);
        assert_eq!(
            catalog.active_profile_id,
            speedia_core::profile::BUILTIN_PROFILE_FAST_ID
        );

        // Trigger tuner checkpoint check via status snapshot and bench cache check via cache command.
        let _tuner_snap = build_tuner_status_snapshot(&state, None, None);
        let _ = clear_bench_cache_for_state(&state).expect("quarantine corrupt bench_cache.json");

        let notices = state.quarantine_notices();
        assert!(
            notices.iter().any(|n| n.contains("engine.json")),
            "expected quarantine notice for engine.json, got: {notices:?}"
        );
        assert!(
            notices.iter().any(|n| n.contains("profiles.json")),
            "expected quarantine notice for profiles.json, got: {notices:?}"
        );
        assert!(
            notices.iter().any(|n| n.contains("bench_cache.json")),
            "expected quarantine notice for bench_cache.json, got: {notices:?}"
        );
        assert!(
            notices.iter().any(|n| n.contains("tuner_checkpoint.json")),
            "expected quarantine notice for tuner_checkpoint.json, got: {notices:?}"
        );
        state.dismiss_quarantine_notices();
        assert!(state.quarantine_notices().is_empty());

        // Corrupt files were quarantined to *.corrupt.*.bak instead of silently discarded.
        let config_entries: Vec<String> = std::fs::read_dir(&paths.config_dir)
            .expect("read config dir")
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        let cache_entries: Vec<String> = std::fs::read_dir(&paths.cache_dir)
            .expect("read cache dir")
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            config_entries
                .iter()
                .any(|n| n.starts_with("engine.json.corrupt.") && n.ends_with(".bak")),
            "engine.json backup missing: {config_entries:?}"
        );
        assert!(
            config_entries
                .iter()
                .any(|n| n.starts_with("profiles.json.corrupt.") && n.ends_with(".bak")),
            "profiles.json backup missing: {config_entries:?}"
        );
        assert!(
            cache_entries
                .iter()
                .any(|n| n.starts_with("bench_cache.json.corrupt.") && n.ends_with(".bak")),
            "bench_cache.json backup missing: {cache_entries:?}"
        );
        assert!(
            cache_entries
                .iter()
                .any(|n| n.starts_with("tuner_checkpoint.json.corrupt.") && n.ends_with(".bak")),
            "tuner_checkpoint.json backup missing: {cache_entries:?}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ipc_bounds_reject_unbounded_lifecycle_options_and_tuner_budget() {
        let root = std::env::temp_dir().join(format!("speedia_h2_08_ipc_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        paths.ensure_dirs().expect("ensure dirs");
        let state = AppEngineState::with_platform(
            paths.clone(),
            Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
        );

        let valid_cfg = EngineConfig::new("model.gguf");
        let bad_cases = [
            LifecycleOptions {
                auto_restart: AutoRestartConfig {
                    enabled: true,
                    max_attempts: 999,
                    backoff_ms: 500,
                },
                ..LifecycleOptions::default()
            },
            LifecycleOptions {
                auto_restart: AutoRestartConfig {
                    enabled: true,
                    max_attempts: 2,
                    backoff_ms: 999_999,
                },
                ..LifecycleOptions::default()
            },
            LifecycleOptions {
                startup_timeout_secs: u64::MAX,
                ..LifecycleOptions::default()
            },
            LifecycleOptions {
                idle_timeout_secs: Some(0),
                ..LifecycleOptions::default()
            },
            LifecycleOptions {
                idle_timeout_secs: Some(u64::MAX),
                ..LifecycleOptions::default()
            },
        ];
        for bad_opts in bad_cases {
            assert!(
                start_engine_blocking(&state, valid_cfg.clone(), bad_opts, None).is_err(),
                "unbounded LifecycleOptions must be rejected"
            );
        }

        // Tuner time_budget_secs bounds
        assert_eq!(
            resolve_tuner_budget_secs(None).unwrap(),
            DEFAULT_TIME_BUDGET_SECS
        );
        assert_eq!(resolve_tuner_budget_secs(Some(60)).unwrap(), 60);
        assert!(resolve_tuner_budget_secs(Some(0)).is_err());
        assert!(resolve_tuner_budget_secs(Some(4)).is_err());
        assert!(resolve_tuner_budget_secs(Some(u64::MAX)).is_err());

        // Profile ID IPC validation
        assert!(validate_ipc_profile_id("builtin:fast").is_ok());
        assert!(validate_ipc_profile_id("custom:my_preset-1").is_ok());
        assert!(validate_ipc_profile_id("../../CON").is_err());
        assert!(validate_ipc_profile_id("bad\nid").is_err());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn tauri_capabilities_are_minimal_and_csp_is_strict() {
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));

        let cap_raw = std::fs::read_to_string(manifest_dir.join("capabilities/default.json"))
            .expect("read capabilities/default.json");
        let cap_json: serde_json::Value =
            serde_json::from_str(&cap_raw).expect("parse capabilities/default.json");
        let perms: Vec<&str> = cap_json["permissions"]
            .as_array()
            .expect("permissions array")
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert_eq!(
            perms,
            vec!["core:event:allow-listen", "core:event:allow-unlisten"],
            "capabilities/default.json must grant only event listen/unlisten"
        );

        let conf_raw = std::fs::read_to_string(manifest_dir.join("tauri.conf.json"))
            .expect("read tauri.conf.json");
        let conf_json: serde_json::Value =
            serde_json::from_str(&conf_raw).expect("parse tauri.conf.json");
        let csp = conf_json["app"]["security"]["csp"]
            .as_str()
            .expect("CSP string must be configured");
        assert!(
            !csp.contains("'unsafe-inline'") && !csp.contains("'unsafe-eval'"),
            "CSP must not allow unsafe-inline or unsafe-eval: {csp}"
        );
        for required_directive in [
            "default-src 'none'",
            "script-src 'self'",
            "style-src 'self'",
            "object-src 'none'",
            "base-uri 'none'",
            "form-action 'none'",
            "frame-ancestors 'none'",
        ] {
            assert!(
                csp.contains(required_directive),
                "CSP missing required directive '{required_directive}': {csp}"
            );
        }
    }

    #[test]
    fn start_engine_is_blocked_while_autotuner_is_running() {
        let root =
            std::env::temp_dir().join(format!("speedia_h04_tuner_block_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        paths.ensure_dirs().expect("ensure dirs");

        let state = AppEngineState::with_platform(
            paths,
            Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
        );
        {
            let mut snap = state.tuner.snapshot.lock().expect("lock tuner");
            snap.state = TunerStateKind::Running;
        }
        assert!(state.tuner.is_running());

        let err = start_engine_blocking(
            &state,
            EngineConfig::new("model.gguf"),
            LifecycleOptions::default(),
            None,
        )
        .expect_err("server launch must be blocked while tuner is running");
        assert!(
            err.contains("llama-bench") || err.contains("optimization"),
            "unexpected error: {err}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn tuner_run_guard_recovers_from_worker_panic_and_notifies_join() {
        let tuner = Arc::new(TunerController::new());
        {
            let mut snap = tuner.snapshot.lock().expect("lock snapshot");
            snap.state = TunerStateKind::Running;
        }
        *tuner.cancel_flag.lock().expect("lock cancel") = Some(Arc::new(AtomicBool::new(false)));
        tuner.mark_worker_started();

        let test_root =
            std::env::temp_dir().join(format!("speedia_tuner_guard_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&test_root);
        let test_paths = SpeediaPaths::from_base_dir(&test_root);
        let _ = test_paths.ensure_dirs();
        let test_platform: Arc<dyn Platform> =
            Arc::new(speedia_platform::MockPlatform::windows_with_high_performance());
        let test_state = AppEngineState::with_platform(test_paths, test_platform);
        *test_state.tuner.snapshot.lock().expect("lock snapshot") = TunerRuntimeSnapshot {
            state: TunerStateKind::Running,
            model_path: Some("demo.gguf".to_owned()),
            goal: Some(OptimizationGoal::Fast),
            progress: None,
            report: None,
            cached_report_available: false,
            checkpoint: None,
            error: None,
        };
        let panel_snap = test_state
            .web_panel
            .start(test_state.clone(), None)
            .expect("start web panel");
        let port = panel_snap.active_port.expect("port");
        let token = panel_snap
            .url_with_token
            .as_deref()
            .and_then(|u| u.split("?t=").nth(1))
            .expect("token")
            .to_owned();
        let cookie = {
            use std::io::{Read, Write};
            let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect");
            s.set_read_timeout(Some(Duration::from_secs(2))).ok();
            s.write_all(
                format!(
                    "GET /?t={token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
                )
                .as_bytes(),
            )
            .expect("handshake");
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            let txt = String::from_utf8_lossy(&buf);
            txt.lines()
                .find(|l| l.to_ascii_lowercase().starts_with("set-cookie:"))
                .and_then(|l| l.split_once(':'))
                .and_then(|(_, v)| v.split(';').next())
                .expect("cookie")
                .trim()
                .to_owned()
        };
        let mut sse = std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect sse");
        sse.set_read_timeout(Some(Duration::from_secs(2))).ok();
        {
            use std::io::{Read, Write};
            sse.write_all(
                format!(
                    "GET /events HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nAccept: text/event-stream\r\n\r\n"
                )
                .as_bytes(),
            )
            .expect("sse req");
            let mut init = [0u8; 2048];
            let _ = sse.read(&mut init);
        }

        let tuner_for_thread = Arc::clone(&test_state.tuner);
        let wp_for_thread = Arc::clone(&test_state.web_panel);
        let mgr_for_thread = Arc::clone(&test_state.manager);
        let handle = std::thread::spawn(move || {
            let _guard = TunerRunGuard::new(
                tuner_for_thread,
                wp_for_thread,
                mgr_for_thread,
                None,
                Some("demo.gguf".to_owned()),
                Some(OptimizationGoal::Fast),
            );
            panic!("simulated autotune worker panic");
        });
        test_state.tuner.store_worker_handle(handle);

        test_state.tuner.join_with_timeout(Duration::from_secs(2));
        assert!(
            !test_state.tuner.is_running(),
            "TunerController must exit Running state after worker panic"
        );
        let snap = test_state.tuner.snapshot();
        assert_eq!(snap.state, TunerStateKind::Failed);
        assert!(snap.error.is_some());
        assert!(test_state.tuner.cancel_flag.lock().unwrap().is_none());

        let mut sse_out = String::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !sse_out.contains("\"tuner_running\":false") && std::time::Instant::now() < deadline {
            use std::io::Read;
            let mut buf = [0u8; 2048];
            match sse.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => sse_out.push_str(&String::from_utf8_lossy(&buf[..n])),
                Err(_) => break,
            }
        }
        assert!(
            sse_out.contains("\"tuner_running\":false"),
            "TunerRunGuard must broadcast tuner_running=false over SSE: {sse_out}"
        );
        drop(sse);
        test_state.web_panel.stop();
        test_state.telemetry.shutdown();
        let _ = std::fs::remove_dir_all(&test_root);
    }

    #[test]
    fn lightweight_priority_override_does_not_overwrite_global_engine_settings() {
        let root =
            std::env::temp_dir().join(format!("speedia_h09_prio_override_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        paths.ensure_dirs().expect("ensure dirs");

        let dummy_bin = root.join(server_exe_name());
        std::fs::write(&dummy_bin, b"not-a-real-exe").expect("write dummy bin");
        let mut initial = EngineSettings {
            custom_binary_path: Some(dummy_bin),
            process_priority: ProcessPriority::High,
            ..EngineSettings::default()
        };
        initial.port = 18099;
        save_settings(&paths, &initial).expect("save initial settings");

        let state = AppEngineState::with_platform(
            paths.clone(),
            Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
        );
        let mut opts = LifecycleOptions::default();
        opts.system_tuning.process_priority = ProcessPriority::High;

        let _ = start_engine_blocking(
            &state,
            EngineConfig::new("light.gguf"),
            opts,
            Some(ProcessPriority::Normal),
        );

        let persisted = speedia_engine::load_settings(&paths).expect("reload settings");
        assert_eq!(
            persisted.process_priority,
            ProcessPriority::High,
            "profile priority override must NOT overwrite global process_priority in engine.json"
        );
        assert_eq!(
            state.system_guard.current_tuning_options().process_priority,
            ProcessPriority::High
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn release_workflow_avoids_shell_injection_global_write_and_clobber() {
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
        let release_yml = std::fs::read_to_string(repo_root.join(".github/workflows/release.yml"))
            .expect("read release.yml");

        // 1. No untrusted GitHub expression interpolated inside run: blocks.
        let mut in_run_block = false;
        let mut run_indent = 0_usize;
        for (idx, line) in release_yml.lines().enumerate() {
            let trimmed = line.trim();
            let indent = line.len() - line.trim_start().len();
            if in_run_block && !trimmed.is_empty() && indent <= run_indent {
                in_run_block = false;
            }
            if in_run_block {
                assert!(
                    !trimmed.contains("${{ inputs.") && !trimmed.contains("${{ github.ref_name"),
                    "release.yml line {} interpolates untrusted expression inside run block: {trimmed}",
                    idx + 1
                );
            }
            if trimmed.starts_with("run:") {
                if trimmed.contains("${{ inputs.") || trimmed.contains("${{ github.ref_name") {
                    panic!(
                        "release.yml line {} interpolates untrusted expression in run: {trimmed}",
                        idx + 1
                    );
                }
                if trimmed.ends_with('|') || trimmed.ends_with('>') {
                    in_run_block = true;
                    run_indent = indent;
                }
            }
        }

        // 2. Top-level permissions must not grant contents: write globally.
        let before_jobs = release_yml.split("\njobs:").next().unwrap_or(&release_yml);
        assert!(
            !before_jobs.contains("contents: write"),
            "release.yml must not grant global contents: write at workflow root"
        );

        // 3. No --clobber overwriting existing releases; checkout uses persist-credentials: false and tag ref.
        assert!(
            !release_yml.contains("--clobber"),
            "release.yml must not overwrite existing releases with --clobber"
        );
        assert!(
            release_yml.contains("persist-credentials: false"),
            "release.yml checkout must disable persist-credentials"
        );
        assert!(
            release_yml.contains("refs/tags/"),
            "release.yml must check out the resolved release tag ref"
        );
        // 4. publish-release runs without actions/checkout, so gh commands must target the repo explicitly.
        assert!(
            release_yml.contains("GH_REPO: ${{ github.repository }}"),
            "release.yml publish-release must set GH_REPO since it runs without a git checkout"
        );
        assert!(
            release_yml.contains("--repo \"$GH_REPO\""),
            "release.yml gh commands must pass --repo \"$GH_REPO\" explicitly"
        );
        assert!(
            release_yml.contains("--verify-tag"),
            "release.yml gh release create must pass --verify-tag to avoid creating a tag on main"
        );
    }

    #[test]
    fn ci_workflows_pin_action_shas_restrict_permissions_audit_deps_and_harden_packaging() {
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
        for wf_name in ["ci.yml", "release.yml"] {
            let content =
                std::fs::read_to_string(repo_root.join(".github/workflows").join(wf_name))
                    .expect("read workflow");
            let mut saw_checkout = false;
            let mut checkout_has_persist_false = false;
            for (idx, line) in content.lines().enumerate() {
                let trimmed = line.trim();
                if let Some(after_uses) = trimmed
                    .strip_prefix("- uses:")
                    .or_else(|| trimmed.strip_prefix("uses:"))
                {
                    let spec = after_uses.trim().split('#').next().unwrap_or("").trim();
                    let (_, rev) = spec.split_once('@').unwrap_or_else(|| {
                        panic!("{wf_name}:{} uses action without '@': {spec}", idx + 1)
                    });
                    assert!(
                        rev.len() == 40
                            && rev.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
                        "{wf_name}:{} must pin action '{spec}' to a 40-char commit SHA, got '{rev}'",
                        idx + 1
                    );
                    if spec.starts_with("actions/checkout@") {
                        saw_checkout = true;
                    }
                }
                if trimmed == "persist-credentials: false" {
                    checkout_has_persist_false = true;
                }
            }
            assert!(
                !saw_checkout || checkout_has_persist_false,
                "{wf_name} actions/checkout must set persist-credentials: false"
            );
        }

        let ci_yml = std::fs::read_to_string(repo_root.join(".github/workflows/ci.yml"))
            .expect("read ci.yml");
        assert!(
            ci_yml.contains("permissions:") && ci_yml.contains("contents: read"),
            "ci.yml must declare minimal permissions: contents: read"
        );
        assert!(ci_yml.contains("npm audit"), "ci.yml must run npm audit");
        assert!(
            ci_yml.contains("cargo audit"),
            "ci.yml must run cargo audit"
        );
        assert!(
            ci_yml.contains("cargo deny check"),
            "ci.yml must run cargo deny check"
        );
        assert!(
            ci_yml.contains("clippy::unwrap_used"),
            "ci.yml must enforce clippy::unwrap_used"
        );

        let deny_toml =
            std::fs::read_to_string(repo_root.join("deny.toml")).expect("read deny.toml");
        assert!(
            deny_toml.contains("allow-wildcard-paths = true"),
            "deny.toml must set allow-wildcard-paths = true for internal workspace path crates"
        );
        assert!(
            !deny_toml.contains("CDLA-Permissive-2.0"),
            "deny.toml must not list unused CDLA-Permissive-2.0 license allowance (H6-10)"
        );
        for manifest_rel in [
            "crates/speedia-core/Cargo.toml",
            "crates/speedia-platform/Cargo.toml",
            "crates/speedia-engine/Cargo.toml",
            "crates/speedia-cli/Cargo.toml",
            "src-tauri/Cargo.toml",
        ] {
            let raw = std::fs::read_to_string(repo_root.join(manifest_rel))
                .expect("read workspace member Cargo.toml");
            assert!(
                raw.contains("publish = false"),
                "{manifest_rel} must set publish = false so cargo deny allow-wildcard-paths applies"
            );
        }
        assert!(
            repo_root.join(".github/dependabot.yml").is_file(),
            ".github/dependabot.yml must exist"
        );

        let pkg_ps1 = std::fs::read_to_string(repo_root.join("scripts/package-windows.ps1"))
            .expect("read package-windows.ps1");
        assert!(
            pkg_ps1.contains("Remove-Item -Recurse -Force $ReleaseDir"),
            "package-windows.ps1 must clean $ReleaseDir before packaging"
        );
        assert!(
            pkg_ps1.contains("Expected NSIS installer")
                && pkg_ps1.contains("Expected MSI installer"),
            "package-windows.ps1 must throw when requested NSIS or MSI installer is missing"
        );

        let pkg_linux = std::fs::read_to_string(repo_root.join("scripts/package-linux.sh"))
            .expect("read package-linux.sh");
        assert!(
            pkg_linux.contains("set -euo pipefail")
                && pkg_linux.contains("rm -rf \"$STAGING_DIR\" \"$RELEASE_DIR\"")
                && pkg_linux.contains("THIRD_PARTY_LICENSES.txt")
                && pkg_linux.contains("Expected AppImage bundle")
                && pkg_linux.contains("Expected DEB package"),
            "package-linux.sh must harden shell mode, clean output dirs, bundle licenses, and fail on missing bundles"
        );

        let pkg_macos = std::fs::read_to_string(repo_root.join("scripts/package-macos.sh"))
            .expect("read package-macos.sh");
        assert!(
            pkg_macos.contains("set -euo pipefail")
                && pkg_macos.contains("rm -rf \"$STAGING_DIR\" \"$RELEASE_DIR\"")
                && pkg_macos.contains("THIRD_PARTY_LICENSES.txt")
                && pkg_macos.contains("Expected DMG bundle")
                && pkg_macos.contains("Expected macOS .app bundle"),
            "package-macos.sh must harden shell mode, clean output dirs, bundle licenses, and fail on missing bundles"
        );

        let release_yml = std::fs::read_to_string(repo_root.join(".github/workflows/release.yml"))
            .expect("read release.yml");
        assert!(
            release_yml.contains("package-linux:")
                && release_yml.contains("package-macos:")
                && release_yml.contains("verify-dry-run:")
                && release_yml
                    .contains("needs: [preflight, package-windows, package-linux, package-macos]")
                && release_yml.contains("needs: [preflight, package-windows]")
                && release_yml.contains("sha256sum -c SHA256SUMS.txt"),
            "release.yml must dry-run all 3 OSes, publish Windows-only, and verify SHA256SUMS.txt"
        );
        assert!(
            ci_yml.contains("cargo build --workspace")
                && !ci_yml.contains("cargo check --workspace --all-targets"),
            "ci.yml must run full cargo build --workspace across Windows, Linux, and macOS"
        );
    }

    #[test]
    fn release_workflow_enforces_dry_run_preflight_windows_only_publish_and_artifact_coverage() {
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
        let release_yml = std::fs::read_to_string(repo_root.join(".github/workflows/release.yml"))
            .expect("read release.yml");

        // D46: dry_run defaults to true on manual workflow_dispatch and skips publishing.
        assert!(
            release_yml.contains("dry_run:")
                && release_yml.contains("type: boolean")
                && release_yml.contains("default: true"),
            "release.yml must define boolean dry_run input defaulting to true"
        );
        assert!(
            release_yml.contains("if: ${{ needs.preflight.outputs.dry_run == 'true' }}")
                && release_yml.contains("if: ${{ needs.preflight.outputs.dry_run == 'false' }}"),
            "release.yml must gate dry-run jobs and publish-release on preflight dry_run output"
        );

        // Preflight security & lint gates must run before packaging/publishing.
        for gate in [
            "preflight:",
            "npm audit --audit-level=moderate",
            "cargo fmt --all -- --check",
            "cargo clippy --workspace --all-targets -- -D warnings",
            "cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used",
            "cargo audit",
            "cargo deny check",
            "generate-third-party-licenses.py --check",
            "gh release view",
        ] {
            assert!(
                release_yml.contains(gate),
                "release.yml preflight must include '{gate}'"
            );
        }

        // Mutable build caches must not contaminate release binaries.
        assert!(
            !release_yml.contains("Swatinem/rust-cache"),
            "release.yml must not use mutable Swatinem/rust-cache"
        );
        assert!(
            !release_yml.contains("cache: npm"),
            "release.yml must not use mutable npm cache"
        );

        // Checksum manifest hashes emitted as outputs and verified after download-artifact.
        assert!(
            release_yml.contains("steps.final_outputs.outputs.version")
                && release_yml.contains("steps.final_outputs.outputs.tag"),
            "release.yml preflight must export tag and version from steps.final_outputs"
        );
        assert!(
            release_yml.contains("sha256sums_hash"),
            "release.yml must pass sha256sums_hash outputs across jobs"
        );
        assert!(
            release_yml.contains("Duplicate artifact:"),
            "release.yml must fail on duplicate artifact filenames when merging"
        );
        assert!(
            release_yml.contains("SpeedIA-${RELEASE_VERSION}-windows-x64-setup.exe")
                && release_yml.contains("SpeedIA-${RELEASE_VERSION}-windows-x64.msi")
                && release_yml.contains("SpeedIA-${RELEASE_VERSION}-windows-x64-portable.zip")
                && release_yml.contains("SpeedIA-${RELEASE_VERSION}-windows-x64-cli.zip")
                && release_yml.contains("SpeedIA-${RELEASE_VERSION}-linux-x64.AppImage")
                && release_yml.contains("SpeedIA-${RELEASE_VERSION}-linux-x64.deb")
                && release_yml.contains("SpeedIA-${RELEASE_VERSION}-linux-x64-portable.tar.gz")
                && release_yml.contains("SpeedIA-${RELEASE_VERSION}-linux-x64-cli.tar.gz")
                && release_yml.contains("SpeedIA-${RELEASE_VERSION}-macos-arm64.dmg")
                && release_yml.contains("SpeedIA-${RELEASE_VERSION}-macos-arm64-app.tar.gz")
                && release_yml.contains("SpeedIA-${RELEASE_VERSION}-macos-arm64-cli.tar.gz"),
            "release.yml must enforce exact expected artifact coverage"
        );
        // D45: publish-release must only download/publish Windows artifacts.
        let publish_section = release_yml
            .split("\n  publish-release:")
            .nth(1)
            .expect("publish-release section");
        assert!(
            publish_section.contains("windows-release-artifacts")
                && !publish_section.contains("linux-release-artifacts")
                && !publish_section.contains("macos-release-artifacts"),
            "publish-release must publish Windows artifacts only (D45)"
        );
    }

    #[test]
    fn packaging_scripts_reject_version_fallback_preserve_backticks_and_drop_empty_deb_depends() {
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
        let pkg_ps1 = std::fs::read_to_string(repo_root.join("scripts/package-windows.ps1"))
            .expect("read package-windows.ps1");
        let pkg_linux = std::fs::read_to_string(repo_root.join("scripts/package-linux.sh"))
            .expect("read package-linux.sh");
        let pkg_macos = std::fs::read_to_string(repo_root.join("scripts/package-macos.sh"))
            .expect("read package-macos.sh");
        let tauri_conf_raw = std::fs::read_to_string(repo_root.join("src-tauri/tauri.conf.json"))
            .expect("read tauri.conf.json");

        // No single-file fallbacks that could rename an older version's bundle.
        for (name, content) in [
            ("package-windows.ps1", pkg_ps1.as_str()),
            ("package-linux.sh", pkg_linux.as_str()),
            ("package-macos.sh", pkg_macos.as_str()),
        ] {
            for forbidden in [
                "$AllNsis",
                "$AllMsi",
                "all_appimages",
                "all_debs",
                "all_dmgs",
            ] {
                assert!(
                    !content.contains(forbidden),
                    "{name} must not contain insecure fallback '{forbidden}'"
                );
            }
            assert!(
                content.contains("tauri.conf.json"),
                "{name} must validate version against tauri.conf.json"
            );
        }

        // Windows portable README must use single-quoted literal here-string so backticks survive.
        assert!(
            pkg_ps1.contains("$PortableReadme = @'"),
            "package-windows.ps1 must use literal @' here-string for $PortableReadme"
        );
        assert!(
            pkg_ps1.contains("`portable.flag`") && pkg_ps1.contains("`SHA256SUMS.txt`"),
            "package-windows.ps1 must preserve backticks in README-PORTABLE.txt"
        );

        // Linux & macOS arg validation, permissions, and AppleDouble suppression.
        for (name, content) in [
            ("package-linux.sh", pkg_linux.as_str()),
            ("package-macos.sh", pkg_macos.as_str()),
        ] {
            assert!(
                content.contains("Missing value for $1"),
                "{name} must validate option values before shift 2"
            );
            assert!(
                content.contains("No bundles requested"),
                "{name} must reject empty --bundles"
            );
        }
        assert!(
            pkg_linux.contains("chmod 644") && pkg_linux.contains("--owner=0 --group=0"),
            "package-linux.sh must normalize permissions and tar owner/group"
        );
        assert!(
            pkg_macos.contains("COPYFILE_DISABLE=1")
                && pkg_macos.contains("--no-xattrs")
                && pkg_macos.contains("CFBundleShortVersionString"),
            "package-macos.sh must disable AppleDouble/xattrs and verify CFBundleShortVersionString"
        );

        // tauri.conf.json must not override Debian dependencies with an empty array.
        let tauri_conf: serde_json::Value =
            serde_json::from_str(&tauri_conf_raw).expect("parse tauri.conf.json");
        let deb_depends = tauri_conf
            .get("bundle")
            .and_then(|b| b.get("linux"))
            .and_then(|l| l.get("deb"))
            .and_then(|d| d.get("depends"));
        assert!(
            deb_depends.is_none(),
            "tauri.conf.json must omit bundle.linux.deb.depends instead of setting []"
        );
    }

    #[test]
    fn documentation_matches_v020_decisions_and_security_contract() {
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
        let read_doc = |rel: &str| {
            std::fs::read_to_string(repo_root.join(rel))
                .unwrap_or_else(|e| panic!("failed to read {rel}: {e}"))
        };

        let readme = read_doc("README.md");
        let readme_es = read_doc("README.es.md");
        let changelog = read_doc("CHANGELOG.md");
        let security = read_doc("SECURITY.md");
        let web_panel = read_doc("docs/WEB_PANEL.md");
        let getting_started = read_doc("docs/GETTING_STARTED.md");
        let manual_testing = read_doc("docs/manual-testing.md");
        let contributing = read_doc("CONTRIBUTING.md");

        // manual-testing.md must not instruct removed --accept flag.
        assert!(
            !manual_testing.contains("--accept"),
            "docs/manual-testing.md must not contain removed --accept flag"
        );
        assert!(
            manual_testing.contains("SpeedIA-0.2.0-windows-x64-portable.zip"),
            "docs/manual-testing.md must reference v0.2.0 portable zip"
        );

        // CONTRIBUTING.md reflects Ollama is implemented.
        assert!(
            !contributing.contains("later `Ollama`"),
            "CONTRIBUTING.md must not say Ollama is future work"
        );

        // SECURITY.md matches 302 Found, Ollama loopback, 409, and OS-neutral safety wording.
        assert!(
            security.contains("302 Found")
                && !security.contains("303 See Other")
                && security.contains("Ollama")
                && security.contains("409 Conflict")
                && !security.contains("Windows safety"),
            "SECURITY.md must reflect 302 Found, Ollama, 409 Conflict, and OS-neutral safety wording"
        );

        // docs/WEB_PANEL.md matches 302 Found, D40 start+stop 409, and OS-neutral safety wording.
        assert!(
            web_panel.contains("302 Found")
                && web_panel.contains("409 Conflict")
                && web_panel.contains("D40")
                && !web_panel.contains("Windows safety"),
            "docs/WEB_PANEL.md must reflect 302 Found, D40 start+stop 409, and OS-neutral safety wording"
        );

        // D45: Windows-only v0.2.0 releases; Linux and macOS marked experimental from source.
        for (name, doc) in [
            ("README.md", &readme),
            ("README.es.md", &readme_es),
            ("docs/GETTING_STARTED.md", &getting_started),
        ] {
            assert!(
                doc.contains("D45") && doc.contains("experimental"),
                "{name} must document D45 Windows-only v0.2.0 release and experimental Linux/macOS status"
            );
        }

        // CHANGELOG.md consolidates Stage 8 and Ollama under ## [0.2.0].
        let v020_section = changelog
            .split("## [0.2.0]")
            .nth(1)
            .and_then(|s| s.split("## [0.1.2]").next())
            .expect("CHANGELOG.md must contain ## [0.2.0] before ## [0.1.2]");
        assert!(
            v020_section.contains("Stage 8")
                && v020_section.contains("Ollama")
                && v020_section.contains("D45"),
            "CHANGELOG.md ## [0.2.0] must include Stage 8, Ollama, and D45"
        );
    }

    #[test]
    fn third_party_licenses_are_bundled_and_unused_ui_dialog_plugin_is_removed() {
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
        let licenses_path = repo_root.join("THIRD_PARTY_LICENSES.txt");
        assert!(
            licenses_path.is_file(),
            "THIRD_PARTY_LICENSES.txt must exist at repository root"
        );
        let licenses =
            std::fs::read_to_string(&licenses_path).expect("read THIRD_PARTY_LICENSES.txt");

        // All 5 runtime MPL-2.0 crates must be disclosed with MPL-2.0 source links (MPL-2.0 §3.3).
        for required_token in [
            "MPL-2.0",
            "option-ext",
            "cssparser",
            "cssparser-macros",
            "dtoa-short",
            "selectors",
            "Apache-2.0",
            "ISC",
            "BSD-3-Clause",
            "Unicode-3.0",
            "Zlib",
            "CDLA-Permissive-2.0",
        ] {
            assert!(
                licenses.contains(required_token),
                "THIRD_PARTY_LICENSES.txt must document '{required_token}'"
            );
        }

        let pkg_ps1 = std::fs::read_to_string(repo_root.join("scripts/package-windows.ps1"))
            .expect("read package-windows.ps1");
        assert!(
            pkg_ps1.contains("THIRD_PARTY_LICENSES.txt"),
            "package-windows.ps1 must bundle THIRD_PARTY_LICENSES.txt in portable ZIP"
        );

        let tauri_conf = std::fs::read_to_string(repo_root.join("src-tauri/tauri.conf.json"))
            .expect("read tauri.conf.json");
        assert!(
            tauri_conf.contains("THIRD_PARTY_LICENSES.txt"),
            "tauri.conf.json must include THIRD_PARTY_LICENSES.txt in bundle.resources"
        );

        let ui_pkg = std::fs::read_to_string(repo_root.join("ui/package.json"))
            .expect("read ui/package.json");
        assert!(
            !ui_pkg.contains("@tauri-apps/plugin-dialog"),
            "unused @tauri-apps/plugin-dialog must be removed from ui/package.json"
        );

        let download_rs =
            std::fs::read_to_string(repo_root.join("crates/speedia-engine/src/download.rs"))
                .expect("read download.rs");
        assert!(
            !download_rs.contains("append_dir_all"),
            "download.rs must not invoke tar::Builder::append_dir_all (CVE-2026-70622)"
        );
    }

    #[test]
    fn autotune_worker_synchronizes_bench_io_lock_with_clear_bench_cache() {
        let root = std::env::temp_dir().join(format!("speedia_v03_lock_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        paths.ensure_dirs().expect("ensure dirs");

        let bin_dir = root.join("bin");
        std::fs::create_dir_all(&bin_dir).expect("create bin dir");
        let bench_name = if cfg!(target_os = "windows") {
            "llama-bench.exe"
        } else {
            "llama-bench"
        };
        let bench_bin = bin_dir.join(bench_name);
        let fake_bench_src = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("tests/fixtures/fake_llama_bench.rs");
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
        let compile = std::process::Command::new(rustc)
            .arg(&fake_bench_src)
            .arg("-o")
            .arg(&bench_bin)
            .status()
            .expect("compile fake_llama_bench");
        assert!(compile.success(), "rustc failed on fake_llama_bench.rs");

        let server_bin = bin_dir.join(server_exe_name());
        std::fs::write(&server_bin, b"dummy").expect("write dummy server");

        let settings = EngineSettings {
            custom_binary_path: Some(server_bin),
            selected_engine_id: Some("custom:user".to_owned()),
            ..EngineSettings::default()
        };
        save_settings(&paths, &settings).expect("save settings");

        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("tests/fixtures/small_3b_q4_k_m.gguf");
        let model = read_model_info(&fixture).expect("read fixture model");
        let state = AppEngineState::with_platform(
            paths.clone(),
            Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
        );

        let mut stale_model = model.clone();
        stale_model.path = "stale_other_model.gguf".to_owned();
        let hw = collect_hardware_for_platform(state.platform.as_ref(), &state.paths, None);
        let stale_key = BenchCacheKey::build_full(
            &stale_model,
            Some("13091 (fakebench)"),
            &["Vulkan".to_owned()],
            &hw,
            false,
            Some(OptimizationGoal::Fast),
            None,
        );
        let stale_cfg = EngineConfig::new(&stale_model.path);
        let stale_meas = speedia_core::tuner::BenchMeasurement {
            pp_tokens_per_sec: 100.0,
            tg_tokens_per_sec: 20.0,
            pp_samples: vec![100.0],
            tg_samples: vec![20.0],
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
        let stale_report = TunerReport {
            schema: speedia_core::tuner::TUNER_REPORT_SCHEMA_V2.to_owned(),
            cache_key: stale_key.clone(),
            cache_key_digest: stale_key.digest(),
            from_cache: false,
            completed: true,
            budget_exhausted: false,
            steps_done: None,
            steps_total: None,
            saved_to_cache: true,
            selected_goal: OptimizationGoal::Fast,
            model_name: "stale".to_owned(),
            quantization: "Q4_K_M".to_owned(),
            engine_version: Some("13091 (fakebench)".to_owned()),
            power_state: hw.power.as_option().copied(),
            extended_thermal_test: false,
            throttling_detected: false,
            elapsed_ms: 5,
            defaults_config: None,
            defaults_pp_tps: None,
            defaults_tg_tps: None,
            baseline_config: stale_cfg.clone(),
            baseline_pp_tps: 100.0,
            baseline_tg_tps: 20.0,
            chosen_config: stale_cfg.clone(),
            chosen_pp_tps: 100.0,
            chosen_tg_tps: 20.0,
            tg_improvement_percent: 0.0,
            pp_improvement_percent: 0.0,
            tg_delta_vs_defaults_percent: None,
            pp_delta_vs_defaults_percent: None,
            tg_delta_vs_heuristic_percent: 0.0,
            pp_delta_vs_heuristic_percent: 0.0,
            defaults_were_already_best: false,
            heuristic_was_already_best: true,
            profiles: speedia_core::tuner::generate_three_profiles(
                &hw,
                &stale_model,
                None,
                Some("13091 (fakebench)"),
                &stale_cfg,
                &stale_meas,
                &[],
            ),
            trials: Vec::new(),
            alternatives: Vec::new(),
            warnings: Vec::new(),
        };
        // 1. Seed a cache hit for `fixture` and hold `state.bench_io_lock`: the worker MUST wait
        //    on `bench_io_lock` before reading `bench_cache.json` instead of bypassing it.
        let hit_opts = TunerOptions {
            time_budget_secs: 60,
            ..TunerOptions::default()
        };
        let hit_workload = speedia_core::tuner::BenchWorkload::for_hardware(&hw, &hit_opts);
        let hit_key = BenchCacheKey::build_full(
            &model,
            Some("13091 (fakebench)"),
            &["Vulkan".to_owned()],
            &hw,
            false,
            Some(OptimizationGoal::Fast),
            Some(&hit_workload),
        );
        let hit_cfg = EngineConfig::new(&model.path);
        let hit_report = TunerReport {
            schema: speedia_core::tuner::TUNER_REPORT_SCHEMA_V2.to_owned(),
            cache_key: hit_key.clone(),
            cache_key_digest: hit_key.digest(),
            from_cache: false,
            completed: true,
            budget_exhausted: false,
            steps_done: None,
            steps_total: None,
            saved_to_cache: true,
            selected_goal: OptimizationGoal::Fast,
            model_name: "small".to_owned(),
            quantization: "Q4_K_M".to_owned(),
            engine_version: Some("13091 (fakebench)".to_owned()),
            power_state: hw.power.as_option().copied(),
            extended_thermal_test: false,
            throttling_detected: false,
            elapsed_ms: 5,
            defaults_config: None,
            defaults_pp_tps: None,
            defaults_tg_tps: None,
            baseline_config: hit_cfg.clone(),
            baseline_pp_tps: 100.0,
            baseline_tg_tps: 20.0,
            chosen_config: hit_cfg.clone(),
            chosen_pp_tps: 100.0,
            chosen_tg_tps: 20.0,
            tg_improvement_percent: 0.0,
            pp_improvement_percent: 0.0,
            tg_delta_vs_defaults_percent: None,
            pp_delta_vs_defaults_percent: None,
            tg_delta_vs_heuristic_percent: 0.0,
            pp_delta_vs_heuristic_percent: 0.0,
            defaults_were_already_best: false,
            heuristic_was_already_best: true,
            profiles: speedia_core::tuner::generate_three_profiles(
                &hw,
                &model,
                None,
                Some("13091 (fakebench)"),
                &hit_cfg,
                &stale_meas,
                &[],
            ),
            trials: Vec::new(),
            alternatives: Vec::new(),
            warnings: Vec::new(),
        };
        let mut hit_store = BenchCacheStore::new();
        hit_store.upsert(hit_key, hit_report);
        hit_store
            .save_to_path(&paths.bench_cache_path())
            .expect("save hit cache");

        let io_guard = lock_unpoisoned(&state.bench_io_lock);
        let (tx, rx) = std::sync::mpsc::channel();
        let state_hit = state.clone();
        let fixture_hit = fixture.clone();
        let hit_handle = std::thread::spawn(move || {
            let cancel = Arc::new(AtomicBool::new(false));
            let res = run_autotune_worker_core(&state_hit, &fixture_hit, hit_opts, cancel, |_| {});
            let _ = tx.send(res);
        });

        assert!(
            matches!(
                rx.recv_timeout(std::time::Duration::from_millis(2500)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            ),
            "autotune worker must block on state.bench_io_lock instead of bypassing it"
        );
        drop(io_guard);
        let hit_outcome = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("worker completes once bench_io_lock is released")
            .expect("hit ok");
        hit_handle.join().expect("join hit worker");
        assert!(matches!(
            hit_outcome,
            TunerOutcome::Completed(ref rep) if rep.from_cache
        ));

        // 2. Seed a stale cache entry, run autotune, and invoke `clear_bench_cache_for_state`
        //    mid-run: `bench_io_lock` must NOT be held across `llama-bench` and stale entries
        //    must NOT be reintroduced when the worker persists the new result.
        let mut cache_store = BenchCacheStore::new();
        cache_store.upsert(stale_key.clone(), stale_report);
        cache_store
            .save_to_path(&paths.bench_cache_path())
            .expect("save stale cache");

        let cleared_mid_run = Arc::new(AtomicBool::new(false));
        let cleared_flag = Arc::clone(&cleared_mid_run);
        let state_worker = state.clone();
        let fixture_worker = fixture.clone();
        let handle = std::thread::spawn(move || {
            let cancel = Arc::new(AtomicBool::new(false));
            run_autotune_worker_core(
                &state_worker,
                &fixture_worker,
                TunerOptions {
                    time_budget_secs: 60,
                    ..TunerOptions::default()
                },
                cancel,
                |ev| {
                    if ev.phase == speedia_core::tuner::TunerStep::Baseline
                        && !cleared_flag.swap(true, Ordering::SeqCst)
                    {
                        assert!(
                            state_worker.bench_io_lock.try_lock().is_ok(),
                            "bench_io_lock must not be held during llama-bench progress callbacks"
                        );
                        clear_bench_cache_for_state(&state_worker)
                            .expect("clear_bench_cache_for_state succeeds mid-run");
                    }
                },
            )
        });

        let outcome = handle
            .join()
            .expect("join autotune worker")
            .expect("autotune ok");
        assert!(matches!(outcome, TunerOutcome::Completed(_)));
        assert!(cleared_mid_run.load(Ordering::SeqCst));

        let (final_store, warn) = BenchCacheStore::load_or_quarantine(&paths.bench_cache_path());
        assert!(warn.is_none());
        assert!(
            final_store.find(&stale_key).is_none(),
            "entries cleared via clear_bench_cache mid-run must not be reintroduced"
        );
        assert_eq!(final_store.entries.len(), 1);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cache_and_checkpoint_lookups_hit_when_llama_bench_differs_from_llama_server() {
        let root = std::env::temp_dir().join(format!("speedia_v04_probe_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        paths.ensure_dirs().expect("ensure dirs");

        let bin_dir = root.join("bin");
        std::fs::create_dir_all(&bin_dir).expect("create bin dir");
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());

        // Compile fake_llama_bench.rs (reports version "13091 (fakebench)" and backend "Vulkan").
        let bench_name = if cfg!(target_os = "windows") {
            "llama-bench.exe"
        } else {
            "llama-bench"
        };
        let bench_bin = bin_dir.join(bench_name);
        let fake_bench_src = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("tests/fixtures/fake_llama_bench.rs");
        let status_bench = std::process::Command::new(&rustc)
            .arg(&fake_bench_src)
            .arg("-o")
            .arg(&bench_bin)
            .status()
            .expect("compile fake_llama_bench");
        assert!(
            status_bench.success(),
            "rustc failed on fake_llama_bench.rs"
        );

        // Compile a minimal divergent llama-server (reports version "99999 (srv)" and CPU-only).
        let server_src = root.join("divergent_server.rs");
        std::fs::write(
            &server_src,
            r#"
fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--version") {
        println!("version: 99999 (srv)");
    } else if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("usage: llama-server [options]\n  -t, --threads N\n  -ngl, --gpu-layers N\n  -b, --batch-size N\n  -ub, --ubatch-size N\n  -fa, --flash-attn [on|off|auto]\n  -ctk, --cache-type-k T\n  -ctv, --cache-type-v T");
    }
}
"#,
        )
        .expect("write divergent server source");
        let server_bin = bin_dir.join(server_exe_name());
        let status_srv = std::process::Command::new(&rustc)
            .arg(&server_src)
            .arg("-o")
            .arg(&server_bin)
            .status()
            .expect("compile divergent_server");
        assert!(status_srv.success(), "rustc failed on divergent_server.rs");

        let settings = EngineSettings {
            custom_binary_path: Some(server_bin.clone()),
            selected_engine_id: Some("custom:user".to_owned()),
            ..EngineSettings::default()
        };
        save_settings(&paths, &settings).expect("save settings");

        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("tests/fixtures/small_3b_q4_k_m.gguf");
        let state = AppEngineState::with_platform(
            paths.clone(),
            Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
        );

        // Run autotune so `bench_cache.json` stores llama-bench's version ("13091 (fakebench)")
        // and backends (["Vulkan"]), differing from llama-server ("99999 (srv)" / ["cpu"]).
        let cancel = Arc::new(AtomicBool::new(false));
        let outcome = run_autotune_worker_core(
            &state,
            &fixture,
            TunerOptions {
                time_budget_secs: 60,
                ..TunerOptions::default()
            },
            cancel,
            |_| {},
        )
        .expect("autotune succeeds");
        let TunerOutcome::Completed(rep) = outcome else {
            panic!("expected completion");
        };

        // 1. Profile catalog must hydrate from bench_cache despite server/bench divergence.
        let catalog = build_profile_catalog_for_state(&state, Some(&fixture), None)
            .expect("catalog succeeds");
        let fast_profile = &catalog.profiles[0].profile;
        assert!(
            fast_profile.bench_result.is_some(),
            "profile catalog must hit bench_cache using llama-bench probe metadata"
        );
        assert_eq!(fast_profile.config.threads, rep.chosen_config.threads);

        // 2. Profile launch resolution must resolve the tuned config instead of heuristics.
        let launch_cfg = resolve_profile_launch_config(
            &state,
            speedia_core::profile::BUILTIN_PROFILE_FAST_ID,
            &fixture,
            &server_bin,
        )
        .expect("resolve launch config");
        assert_eq!(launch_cfg.threads, rep.chosen_config.threads);
        assert_eq!(launch_cfg.batch_size, rep.chosen_config.batch_size);

        // 3. Tuner status must detect cached_report_available=true AND report checkpoint.compatible=true
        //    even when the checkpoint was created with allow_kv_quality_loss=true.
        let model = read_model_info(&fixture).expect("read fixture model");
        let hw =
            collect_hardware_for_platform(state.platform.as_ref(), &state.paths, Some(&server_bin));
        let cp_key = BenchCacheKey::build_full(
            &model,
            Some("13091 (fakebench)"),
            &["Vulkan".to_owned()],
            &hw,
            true,
            Some(OptimizationGoal::Fast),
            None,
        );
        let cp = TunerCheckpoint {
            schema: speedia_core::tuner::TUNER_CHECKPOINT_SCHEMA_V2.to_owned(),
            cache_key: cp_key,
            model_path: model.path.clone(),
            binary_path: bench_bin.to_string_lossy().into_owned(),
            options: TunerOptions {
                allow_kv_quality_loss: true,
                ..TunerOptions::default()
            },
            created_at_unix_ms: 1,
            updated_at_unix_ms: 2,
            elapsed_ms: 100,
            defaults_attempted: true,
            defaults_config: None,
            defaults_measurement: None,
            baseline_config: Some(rep.baseline_config.clone()),
            baseline_measurement: None,
            current_best_config: Some(rep.chosen_config.clone()),
            current_best_measurement: None,
            current_step_index: 2,
            step3_batch_done: false,
            completed_trials: Vec::new(),
            tested_signatures: Vec::new(),
            oom_ngl_ceiling: None,
            last_ok_ngl: None,
            warnings: Vec::new(),
        };
        cp.save_to_path(&paths.tuner_checkpoint_path())
            .expect("save checkpoint");

        let tuner_snap = build_tuner_status_snapshot(&state, Some(&fixture), None);
        assert!(
            tuner_snap.cached_report_available,
            "tuner status must hit cached report using llama-bench metadata"
        );
        assert!(
            tuner_snap
                .checkpoint
                .as_ref()
                .is_some_and(|summary| summary.compatible),
            "checkpoint created with allow_kv_quality_loss=true must report compatible=true"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn preview_engine_command_succeeds_for_tiny_context_and_minimal_memory_builtin_profiles() {
        let root = std::env::temp_dir().join(format!("speedia_v06_preview_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        paths.ensure_dirs().expect("ensure dirs");
        let state = AppEngineState::with_platform(
            paths.clone(),
            Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
        );

        let mut hw = collect_hardware_for_platform(state.platform.as_ref(), &state.paths, None);
        hw.ram.total_bytes = speedia_core::hardware::Detected::known(8 * 1024 * 1024 * 1024);
        hw.ram.available_bytes = speedia_core::hardware::Detected::known(4 * 1024 * 1024 * 1024);

        let tiny_model = speedia_core::gguf::ModelInfo {
            schema: speedia_core::gguf::MODEL_SCHEMA_V1.to_owned(),
            path: "demo_tiny.gguf".to_owned(),
            file_size_bytes: 512 * 1024 * 1024,
            fast_hash: "tiny123".to_owned(),
            metadata: speedia_core::gguf::GgufMetadata {
                version: 3,
                tensor_count: 10,
                metadata_kv_count: 5,
                architecture: "llama".to_owned(),
                name: Some("TinyCtx".to_owned()),
                size_label: None,
                general_type: None,
                file_type: Some(15),
                quantization: speedia_core::gguf::QuantizationType::Q4KM,
                quantization_version: Some(2),
                n_layer: 32,
                n_embd: 4096,
                n_head: 32,
                n_head_kv: 8,
                key_length: Some(128),
                value_length: Some(128),
                context_length: 64,
                sliding_window: None,
                expert_count: None,
                expert_used_count: None,
                split_count: None,
                split_no: None,
            },
            split_files_found: None,
            split_files_missing: None,
        };
        let mut tight_model = tiny_model.clone();
        tight_model.file_size_bytes = 3_215_000_000;
        tight_model.metadata.context_length = 8192;

        for model in [&tiny_model, &tight_model] {
            for resolved in speedia_core::profile::resolve_builtin_profiles(
                &hw,
                Some(model),
                None,
                "127.0.0.1",
                8080,
            ) {
                resolved
                    .profile
                    .config
                    .validate()
                    .expect("builtin profile config validates");
                preview_command_for_state(&state, None, &resolved.profile.config)
                    .expect("preview_command_for_state succeeds");
            }
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn startup_state_prepares_and_hardens_data_directories() {
        let root =
            std::env::temp_dir().join(format!("speedia_v11_startup_dirs_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);

        let _state = AppEngineState::with_platform(
            paths.clone(),
            Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
        );

        for dir in [
            &paths.config_dir,
            &paths.cache_dir,
            &paths.logs_dir,
            &paths.engines_dir,
        ] {
            assert!(
                dir.is_dir(),
                "startup must create SpeedIA dir '{}'",
                dir.display()
            );
            #[cfg(target_os = "windows")]
            assert!(
                speedia_engine::paths::has_protected_windows_dacl(dir)
                    .expect("inspect Windows DACL"),
                "startup dir '{}' must have SE_DACL_PROTECTED owner-only ACL",
                dir.display()
            );
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(dir)
                    .expect("dir meta")
                    .permissions()
                    .mode()
                    & 0o777;
                assert_eq!(mode, 0o700);
            }
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn accept_managed_engine_serializes_with_download_lock() {
        let root = std::env::temp_dir().join(format!("speedia_v12_lock_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);

        let state = AppEngineState::with_platform(
            paths.clone(),
            Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
        );

        let make_entry = |id: &str, accepted: bool| InstalledEngineEntry {
            id: id.to_owned(),
            tag: id.to_owned(),
            backend: speedia_engine::EngineBackend::Cpu,
            backend_detail: "cpu".to_owned(),
            asset_name: format!("{id}.zip"),
            install_dir: paths.engines_dir.join(id),
            binary_path: paths.engines_dir.join(id).join(server_exe_name()),
            sha256: "a".repeat(64),
            sha256_verified: true,
            companion_asset_name: None,
            companion_sha256: None,
            size_bytes: 1024,
            accepted_by_user: accepted,
            installed_at_unix: 100,
        };

        let mut initial = speedia_engine::InstalledEngineManifest::default();
        initial.entries.push(make_entry("managed:b5001:cpu", false));
        speedia_engine::save_installed_manifest(&paths, &initial).expect("save manifest A");

        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let released = Arc::new(AtomicBool::new(false));
        let worker_state = state.clone();
        let worker_released = Arc::clone(&released);
        let worker_entry_b = make_entry("managed:b5002:cpu", false);

        let handle = std::thread::spawn(move || {
            let _dl_guard = lock_unpoisoned(&worker_state.download_lock);
            locked_tx.send(()).expect("signal locked");
            std::thread::sleep(Duration::from_millis(60));
            let mut m = speedia_engine::load_installed_manifest(&worker_state.paths)
                .expect("reload manifest");
            m.entries.push(worker_entry_b);
            speedia_engine::save_installed_manifest(&worker_state.paths, &m)
                .expect("save manifest B");
            worker_released.store(true, Ordering::SeqCst);
        });

        locked_rx.recv().expect("worker acquired download_lock");
        let accepted = accept_managed_engine_for_state(&state, "managed:b5001:cpu")
            .expect("accept managed engine");
        assert!(
            released.load(Ordering::SeqCst),
            "accept_managed_engine must wait until download_lock is released"
        );
        handle.join().expect("join download worker");
        assert!(accepted.accepted_by_user);

        let final_manifest =
            speedia_engine::load_installed_manifest(&paths).expect("load final manifest");
        assert_eq!(
            final_manifest.entries.len(),
            2,
            "manifest update from download thread must not be lost: {final_manifest:?}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn startup_continues_with_warning_on_unexpected_owner_and_never_exits() {
        let root = std::env::temp_dir().join(format!("speedia_w01_startup_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);

        let mut fatal_errors: Vec<(String, String)> = Vec::new();
        let foreign_sid = "S-1-5-21-555555-666666-777777-1002";
        let ensure_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let ensure_calls_ref = Arc::clone(&ensure_calls);

        let state = prepare_startup_state_with_hooks(
            || Ok(paths.clone()),
            |p| {
                ensure_calls_ref.fetch_add(1, Ordering::SeqCst);
                #[cfg(target_os = "windows")]
                {
                    p.ensure_dirs_with_warnings_using_owner_query(|_| Ok(foreign_sid.to_owned()))
                }
                #[cfg(not(target_os = "windows"))]
                {
                    p.ensure_dirs()?;
                    Ok(vec![format!(
                        "SpeedIA data directory '{}' is owned by unexpected SID '{foreign_sid}'",
                        p.config_dir.display()
                    )])
                }
            },
            Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
            |title, msg| fatal_errors.push((title.to_owned(), msg.to_owned())),
        );

        let state = state.expect("Decision D9: unexpected owner must allow startup to continue");
        assert_eq!(
            ensure_calls.load(Ordering::SeqCst),
            1,
            "startup must prepare data directories exactly once"
        );
        assert!(
            fatal_errors.is_empty(),
            "unexpected owner must not trigger fatal startup error/exit: {fatal_errors:?}"
        );
        let safety_snap = state.system_guard.snapshot();
        assert!(
            safety_snap.runtime_warnings.iter().any(|w| {
                w.code == SafetyWarningCode::DirectoryPermissionsFailed
                    && w.message.contains(&paths.config_dir.display().to_string())
                    && w.message.contains(foreign_sid)
            }),
            "safety snapshot must expose DirectoryPermissionsFailed warning for UI banner"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn startup_shows_visible_fatal_error_for_unwritable_data_directory() {
        let root =
            std::env::temp_dir().join(format!("speedia_w01_unwritable_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create temp root");
        let bad_paths = SpeediaPaths::from_base_dir(&root);
        // Occupy config_dir with a regular file so SpeedIA cannot create/write the directory.
        std::fs::write(&bad_paths.config_dir, b"blocking file").expect("write blocking file");

        let mut fatal_errors: Vec<(String, String)> = Vec::new();
        let state = prepare_startup_state_with_hooks(
            || Ok(bad_paths.clone()),
            SpeediaPaths::ensure_dirs_with_warnings,
            Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
            |title, msg| fatal_errors.push((title.to_owned(), msg.to_owned())),
        );

        assert!(
            state.is_none(),
            "uncreatable/unwritable data directory must abort startup"
        );
        assert_eq!(
            fatal_errors.len(),
            1,
            "fatal startup failure must invoke visible error handler instead of silent exit"
        );
        let (title, body) = &fatal_errors[0];
        assert!(
            title.contains("SpeedIA"),
            "unexpected dialog title: {title}"
        );
        assert!(
            body.contains(&bad_paths.config_dir.display().to_string()),
            "fatal error message must include failing directory path: {body}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn startup_invokes_ensure_dirs_only_once_and_does_not_duplicate_warnings() {
        let root = std::env::temp_dir().join(format!("speedia_w03_once_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);

        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let calls_ref = Arc::clone(&calls);
        let state = prepare_startup_state_with_hooks(
            || Ok(paths.clone()),
            |p| {
                calls_ref.fetch_add(1, Ordering::SeqCst);
                let mut warnings = p.ensure_dirs_with_warnings()?;
                warnings.push("single-pass-dir-warning".to_owned());
                Ok(warnings)
            },
            Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
            |_, _| panic!("unexpected fatal error"),
        )
        .expect("startup succeeds");

        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let matching = state
            .system_guard
            .snapshot()
            .runtime_warnings
            .into_iter()
            .filter(|w| w.message == "single-pass-dir-warning")
            .count();
        assert_eq!(
            matching, 1,
            "directory warning must be recorded once without redundant ensure_dirs pass"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn resume_with_allow_kv_quality_loss_checkpoint_preserves_progress_when_ui_sends_false() {
        let root = std::env::temp_dir().join(format!("speedia_w02_resume_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        paths.ensure_dirs().expect("ensure dirs");

        let bin_dir = root.join("bin");
        std::fs::create_dir_all(&bin_dir).expect("create bin dir");
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());

        let bench_name = if cfg!(target_os = "windows") {
            "llama-bench.exe"
        } else {
            "llama-bench"
        };
        let bench_bin = bin_dir.join(bench_name);
        let fake_bench_src = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("tests/fixtures/fake_llama_bench.rs");
        let status_bench = std::process::Command::new(&rustc)
            .arg(&fake_bench_src)
            .arg("-o")
            .arg(&bench_bin)
            .status()
            .expect("compile fake_llama_bench");
        assert!(
            status_bench.success(),
            "rustc failed on fake_llama_bench.rs"
        );

        let server_src = root.join("minimal_server.rs");
        std::fs::write(
            &server_src,
            r#"
fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--version") {
        println!("version: 13091 (fakebench)");
    } else if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("usage: llama-server [options]\n  -t, --threads N\n  -ngl, --gpu-layers N\n  -b, --batch-size N\n  -ub, --ubatch-size N\n  -fa, --flash-attn [on|off|auto]\n  -ctk, --cache-type-k T\n  -ctv, --cache-type-v T");
    }
}
"#,
        )
        .expect("write minimal server");
        let server_bin = bin_dir.join(server_exe_name());
        let status_srv = std::process::Command::new(&rustc)
            .arg(&server_src)
            .arg("-o")
            .arg(&server_bin)
            .status()
            .expect("compile minimal server");
        assert!(status_srv.success(), "rustc failed on minimal_server.rs");

        let settings = EngineSettings {
            custom_binary_path: Some(server_bin),
            selected_engine_id: Some("custom:user".to_owned()),
            ..EngineSettings::default()
        };
        save_settings(&paths, &settings).expect("save settings");

        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("tests/fixtures/small_3b_q4_k_m.gguf");
        let state = AppEngineState::with_platform(
            paths.clone(),
            Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
        );

        // 1. Run autotune with allow_kv_quality_loss=true and extended_thermal_test=true,
        //    then cancel after 2 trials so a real checkpoint is persisted on disk.
        let cancel_first = Arc::new(AtomicBool::new(false));
        let cancel_trigger = Arc::clone(&cancel_first);
        let first_opts = TunerStartOptions {
            time_budget_secs: Some(900),
            time_budget_explicit: Some(true),
            allow_kv_quality_loss: Some(true),
            force_rerun: Some(false),
            resume: Some(false),
            extended_thermal_test: Some(true),
        };
        let (_, first_outcome) = run_autotune_from_start_options(
            &state,
            &fixture,
            OptimizationGoal::LongContext,
            &first_opts,
            900,
            cancel_first,
            move |ev| {
                if ev.completed_trials >= 2 {
                    cancel_trigger.store(true, Ordering::SeqCst);
                }
            },
        );
        let TunerOutcome::Cancelled { checkpoint } =
            first_outcome.expect("first autotune cancels cleanly")
        else {
            panic!("expected cancelled outcome with saved checkpoint");
        };
        assert!(
            checkpoint.completed_trials.len() >= 2,
            "expected at least 2 saved trials in checkpoint"
        );
        assert!(checkpoint.options.allow_kv_quality_loss);
        assert!(checkpoint.options.extended_thermal_test);

        // 2. Reload tuner status (simulating app restart or Simple<->Advanced mode switch)
        //    and verify checkpoint summary exposes cp.options cleanly.
        let snap = build_tuner_status_snapshot(&state, Some(&fixture), None);
        let summary = snap.checkpoint.expect("checkpoint summary present");
        assert!(summary.compatible, "checkpoint must be compatible");
        assert_eq!(summary.options.goal, OptimizationGoal::LongContext);
        assert_eq!(summary.options.time_budget_secs, 900);
        assert!(summary.options.allow_kv_quality_loss);
        assert!(summary.options.extended_thermal_test);

        // 3. Resume passing default UI options (allow_kv_quality_loss=false, extended_thermal=false,
        //    goal=Fast). Backend must inherit cp.options and actually resume without discarding progress.
        let resume_opts = TunerStartOptions {
            time_budget_secs: Some(600),
            time_budget_explicit: Some(false),
            allow_kv_quality_loss: Some(false),
            force_rerun: Some(false),
            resume: Some(true),
            extended_thermal_test: Some(false),
        };
        let mut saw_resumed_event = false;
        let (effective_goal, resumed_outcome) = run_autotune_from_start_options(
            &state,
            &fixture,
            OptimizationGoal::Fast,
            &resume_opts,
            600,
            Arc::new(AtomicBool::new(false)),
            |ev| {
                if ev.resumed_from_checkpoint {
                    saw_resumed_event = true;
                }
            },
        );
        assert_eq!(effective_goal, OptimizationGoal::LongContext);
        let TunerOutcome::Completed(report) = resumed_outcome.expect("resumed autotune completes")
        else {
            panic!("expected completed report on resume");
        };
        assert!(
            saw_resumed_event,
            "resuming must emit resumed_from_checkpoint=true instead of starting from scratch"
        );
        assert!(
            !report
                .warnings
                .iter()
                .any(|w| w.contains("Ignored incompatible tuner checkpoint")),
            "checkpoint must not be discarded as incompatible: {:?}",
            report.warnings
        );
        assert!(report.cache_key.allow_kv_quality_loss);
        assert!(report.extended_thermal_test);
        assert_eq!(report.selected_goal, OptimizationGoal::LongContext);
        assert!(
            report.trials.len() >= checkpoint.completed_trials.len(),
            "report must retain saved checkpoint trials"
        );
        for (idx, saved_trial) in checkpoint.completed_trials.iter().enumerate() {
            assert_eq!(
                report.trials[idx].candidate_label, saved_trial.candidate_label,
                "saved trial {idx} must be preserved without re-running from trial 0"
            );
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn model_explorer_folders_validation_scan_and_remove_work_safely() {
        let root =
            std::env::temp_dir().join(format!("speedia_tauri_models_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        paths.ensure_dirs().expect("ensure dirs");

        let state = AppEngineState::with_platform(
            paths.clone(),
            Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
        );

        // UNC folder must be rejected
        assert!(add_model_folder_for_state(&state, Path::new(r"\\server\share\models")).is_err());

        // Add repo fixtures directory and scan
        let fixtures_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("tests")
            .join("fixtures");
        let scan = add_model_folder_for_state(&state, &fixtures_dir).expect("add fixtures folder");
        assert_eq!(scan.folders.len(), 1);
        assert!(
            scan.models.len() >= 4,
            "expected all 4 GGUF fixtures, got {}",
            scan.models.len()
        );
        assert!(paths.model_scan_cache_path().is_file());

        // Adding duplicate folder does not create duplicate entries
        let dup_scan = add_model_folder_for_state(&state, &fixtures_dir).expect("add duplicate");
        assert_eq!(dup_scan.folders.len(), 1);

        // Removing a non-configured arbitrary path does not remove the configured folder
        let unchanged = remove_model_folder_for_state(&state, r"C:\NotConfigured\Folder")
            .expect("remove unknown");
        assert_eq!(unchanged.folders.len(), 1);

        // Removing the configured folder clears it cleanly
        let after_remove = remove_model_folder_for_state(&state, &fixtures_dir.to_string_lossy())
            .expect("remove fixtures folder");
        assert!(after_remove.folders.is_empty());
        assert!(after_remove.models.is_empty());

        // Telemetry sampler must have performed zero polls while panel closed & engine stopped
        assert_eq!(state.telemetry.sample_count(), 0);
        state.telemetry.shutdown();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn e6_01_newer_schema_state_files_stay_untouched_and_operate_in_memory_with_notices() {
        let root = std::env::temp_dir().join(format!("speedia_e6_01_tauri_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        paths.ensure_dirs().expect("ensure dirs");

        let engine_v99 = br#"{"schema":"speedia.engine_settings.v99","future":true}"#;
        let profiles_v99 = br#"{"schema":"speedia.profile_store.v99","future":true}"#;
        let bench_v99 = br#"{"schema":"speedia.bench_cache.v99","future":true}"#;
        let cp_v99 = br#"{"schema":"speedia.tuner_checkpoint.v99","future":true}"#;
        let scan_v99 = br#"{"schema":"speedia.model_scan_cache.v99","future":true}"#;

        std::fs::write(paths.engine_settings_path(), engine_v99).expect("write engine v99");
        std::fs::write(paths.profiles_path(), profiles_v99).expect("write profiles v99");
        std::fs::write(paths.bench_cache_path(), bench_v99).expect("write bench v99");
        std::fs::write(paths.tuner_checkpoint_path(), cp_v99).expect("write cp v99");
        std::fs::write(paths.model_scan_cache_path(), scan_v99).expect("write scan v99");

        let state = AppEngineState::with_platform(
            paths.clone(),
            Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
        );

        // Trigger loads & in-memory writes across all five stores.
        let fixtures_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("tests")
            .join("fixtures");
        let scan = add_model_folder_for_state(&state, &fixtures_dir)
            .expect("adding folder must work in memory when engine.json/scan cache are v99");
        assert_eq!(scan.folders.len(), 1);
        assert!(scan.models.len() >= 4);

        let catalog = build_profile_catalog_for_state(&state, None, None)
            .expect("built-in profiles must still load when profiles.json is v99");
        assert_eq!(catalog.profiles.len(), 3);
        let mut mem_profiles = state.load_profiles_checked();
        mem_profiles.active_profile_id =
            speedia_core::profile::BUILTIN_PROFILE_LIGHTWEIGHT_ID.to_owned();
        state
            .save_profiles_checked(&mem_profiles)
            .expect("in-memory profile save succeeds without overwriting v99");
        assert_eq!(
            state.load_profiles_checked().active_profile_id,
            speedia_core::profile::BUILTIN_PROFILE_LIGHTWEIGHT_ID
        );

        let _tuner_snap = build_tuner_status_snapshot(&state, None, None);
        let _ = clear_bench_cache_for_state(&state).expect("in-memory cache clear succeeds");
        let _ =
            clear_tuner_checkpoint_for_state(&state).expect("checkpoint clear must not delete v99");

        // All five files on disk MUST remain byte-for-byte intact and unquarantined.
        assert_eq!(
            std::fs::read(paths.engine_settings_path()).expect("read engine v99"),
            engine_v99
        );
        assert_eq!(
            std::fs::read(paths.profiles_path()).expect("read profiles v99"),
            profiles_v99
        );
        assert_eq!(
            std::fs::read(paths.bench_cache_path()).expect("read bench v99"),
            bench_v99
        );
        assert_eq!(
            std::fs::read(paths.tuner_checkpoint_path()).expect("read cp v99"),
            cp_v99
        );
        assert_eq!(
            std::fs::read(paths.model_scan_cache_path()).expect("read scan v99"),
            scan_v99
        );

        // Notices were recorded for all five stores.
        let notices = state.quarantine_notices();
        for expected_file in [
            "engine.json",
            "profiles.json",
            "bench_cache.json",
            "tuner_checkpoint.json",
            "model_scan_cache.json",
        ] {
            assert!(
                notices
                    .iter()
                    .any(|n| n.contains(expected_file) && n.contains("newer version")),
                "expected newer-schema notice for {expected_file}, got: {notices:?}"
            );
        }

        // No *.corrupt.*.bak files were created.
        for dir in [&paths.config_dir, &paths.cache_dir] {
            let corrupt: Vec<String> = std::fs::read_dir(dir)
                .expect("read dir")
                .filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.contains(".corrupt."))
                .collect();
            assert!(
                corrupt.is_empty(),
                "must never quarantine newer-schema files in {}: {corrupt:?}",
                dir.display()
            );
        }

        state.telemetry.shutdown();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn stage8_ollama_engine_kind_and_command_preview_enforce_loopback() {
        let root = std::env::temp_dir().join(format!(
            "speedia_stage8_ollama_tauri_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        paths.ensure_dirs().expect("ensure dirs");

        let state = AppEngineState::with_platform(
            paths.clone(),
            Arc::new(speedia_platform::MockPlatform::linux_with_performance()),
        );

        let list = set_engine_kind_for_state(&state, EngineKind::Ollama).expect("set ollama kind");
        assert_eq!(list.settings.active_engine_kind, EngineKind::Ollama);
        assert_eq!(list.ollama.port, DEFAULT_OLLAMA_PORT);

        let cfg = EngineConfig {
            host: DEFAULT_HOST.to_owned(),
            port: 11435,
            ctx_size: Some(8192),
            flash_attn: Some(speedia_core::engine_config::FlashAttnMode::On),
            cache_type_k: Some(KvCacheType::Q8_0),
            cache_type_v: Some(KvCacheType::Q8_0),
            mlock: true,
            ..EngineConfig::default()
        };
        let preview = preview_ollama_command_for_state(&state, &cfg, Some("qwen2.5:3b"), Some(180))
            .expect("preview ollama command");
        assert!(
            preview
                .env_vars
                .contains(&("OLLAMA_HOST".to_owned(), "127.0.0.1:11435".to_owned()))
        );
        assert!(
            preview
                .env_vars
                .contains(&("OLLAMA_CONTEXT_LENGTH".to_owned(), "8192".to_owned()))
        );
        assert!(
            preview
                .env_vars
                .contains(&("OLLAMA_KEEP_ALIVE".to_owned(), "180s".to_owned()))
        );
        assert!(preview.omitted_flags.iter().any(|w| w.param == "mlock"));
        assert!(preview.command_line.contains("serve"));

        // Non-loopback host must be rejected (Decision D3).
        let bad_cfg = EngineConfig {
            host: "0.0.0.0".to_owned(),
            port: 11434,
            ..EngineConfig::default()
        };
        assert!(preview_ollama_command_for_state(&state, &bad_cfg, None, None).is_err());

        // Invalid Ollama model tag must be rejected.
        assert!(
            preview_ollama_command_for_state(&state, &cfg, Some("bad;rm -rf /"), None).is_err()
        );

        state.telemetry.shutdown();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn h6_03_tray_should_restart_last_engine_checks_matching_kind_and_binary() {
        let mut snap = EngineRuntimeSnapshot {
            engine_kind: EngineKind::LlamaCpp,
            status: EngineStatus::Stopped,
            binary_path: None,
            active_model: None,
            endpoint: None,
            pid: None,
            command_args: Vec::new(),
            env_vars: Vec::new(),
            command_line: None,
            omitted_flags: Vec::new(),
            restart_attempts: 0,
            max_restart_attempts: 0,
            auto_restart_enabled: false,
            idle_timeout_secs: None,
            idle_remaining_secs: None,
            last_note: None,
            last_note_code: None,
            log_file_path: PathBuf::new(),
            safety_warnings: Vec::new(),
            metrics_enabled: false,
            api_key_protected: false,
        };
        assert!(!tray_should_restart_last_engine(
            &snap,
            EngineKind::LlamaCpp
        ));

        snap.binary_path = Some(PathBuf::from("llama-server"));
        assert!(tray_should_restart_last_engine(&snap, EngineKind::LlamaCpp));
        assert!(!tray_should_restart_last_engine(&snap, EngineKind::Ollama));

        snap.engine_kind = EngineKind::Ollama;
        assert!(tray_should_restart_last_engine(&snap, EngineKind::Ollama));
        assert!(!tray_should_restart_last_engine(
            &snap,
            EngineKind::LlamaCpp
        ));
    }

    #[test]
    fn h5_06_caches_ollama_version_probe_by_path_size_and_mtime() {
        let dir =
            std::env::temp_dir().join(format!("speedia_h5_06_ollama_cache_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = SpeediaPaths::from_base_dir(&dir);
        let state = AppEngineState::with_platform(
            paths,
            Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
        );
        let bin = dir.join(ollama_exe_name());
        std::fs::write(&bin, b"v1").expect("write v1 stub");

        let mut calls = 0_usize;
        let first = state.probe_ollama_version_cached_with_fn(&bin, |_| {
            calls += 1;
            Some("0.33.2".to_owned())
        });
        let second = state.probe_ollama_version_cached_with_fn(&bin, |_| {
            calls += 1;
            Some("0.99.0".to_owned())
        });
        assert_eq!(first.as_deref(), Some("0.33.2"));
        assert_eq!(second.as_deref(), Some("0.33.2"));
        assert_eq!(calls, 1, "second probe must hit cache");

        // Changing binary size invalidates the cached version.
        std::fs::write(&bin, b"v2-longer").expect("write v2 stub");
        let third = state.probe_ollama_version_cached_with_fn(&bin, |_| {
            calls += 1;
            Some("0.34.0".to_owned())
        });
        assert_eq!(third.as_deref(), Some("0.34.0"));
        assert_eq!(calls, 2, "changed binary size must invalidate cache");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn spd_08_configure_web_panel_rejects_engine_port_collision_and_rolls_back_on_save_failure() {
        let dir = std::env::temp_dir().join(format!(
            "speedia_spd08_panel_rollback_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = SpeediaPaths::from_base_dir(&dir);
        paths.ensure_dirs().expect("ensure dirs");
        let state = AppEngineState::with_platform(
            paths.clone(),
            Arc::new(speedia_platform::MockPlatform::windows_with_high_performance()),
        );

        let settings = state.load_settings_checked();
        let err_llama = configure_web_panel_for_state(&state, true, Some(settings.port))
            .expect_err("collision with llama-server port must fail");
        assert!(err_llama.contains("conflicts"));
        assert!(!state.web_panel.snapshot().running);

        let err_ollama = configure_web_panel_for_state(&state, true, Some(settings.ollama_port))
            .expect_err("collision with ollama port must fail");
        assert!(err_ollama.contains("conflicts"));
        assert!(!state.web_panel.snapshot().running);

        // Replacing engine.json with a directory forces save_settings_checked to fail on rename ->
        // web panel must roll back to stopped.
        let settings_path = paths.engine_settings_path();
        let _ = std::fs::remove_file(&settings_path);
        std::fs::create_dir_all(&settings_path).expect("create blocking dir at engine.json");
        let err_save = configure_web_panel_for_state(&state, true, None)
            .expect_err("save failure must propagate");
        assert!(!err_save.is_empty());
        assert!(
            !state.web_panel.snapshot().running,
            "web panel must roll back to stopped when save_settings_checked fails"
        );
        let _ = std::fs::remove_dir_all(&settings_path);

        state.telemetry.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
