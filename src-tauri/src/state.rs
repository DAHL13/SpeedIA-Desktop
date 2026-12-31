use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use speedia_core::models::{MAX_SCAN_CACHE_BYTES, ModelScanCacheStore};
use speedia_core::profile::{MAX_PROFILE_STORE_BYTES, ProfileStore};
use speedia_core::restore::{SafetyWarning, SafetyWarningCode};
use speedia_core::tuner::{BenchCacheStore, MAX_BENCH_CACHE_BYTES, TunerCheckpoint};
use speedia_core::{CoreError, format_newer_schema_notice, is_newer_schema_file};
use speedia_engine::{
    BenchBinaryProbe, BenchCacheIdentity, EngineError, EngineManager, EngineProbeResult,
    EngineSettings, MAX_ENGINE_SETTINGS_BYTES, ReleaseCatalog, SpeediaPaths, TelemetrySampler,
    load_settings_or_quarantine, probe_llama_bench_approved, probe_ollama_version,
    resolve_approved_bench_binary, save_settings,
};
use speedia_platform::{Platform, SystemGuard};
use tauri::Emitter;

use crate::tray::{TrayController, TrayLanguage};
use crate::tuner_controller::TunerController;
use crate::web_panel::WebPanelController;

#[derive(Clone)]
pub(crate) struct CachedBenchProbe {
    pub(crate) path: PathBuf,
    pub(crate) file_len: u64,
    pub(crate) modified: Option<std::time::SystemTime>,
    pub(crate) result: BenchBinaryProbe,
}

#[derive(Clone)]
pub(crate) struct CachedOllamaProbe {
    pub(crate) path: PathBuf,
    pub(crate) file_len: u64,
    pub(crate) modified: Option<std::time::SystemTime>,
    pub(crate) version: Option<String>,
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
    pub(crate) bench_probe_cache: Arc<Mutex<Option<CachedBenchProbe>>>,
    pub(crate) ollama_probe_cache: Arc<Mutex<Option<CachedOllamaProbe>>>,
    pub(crate) in_memory_settings: Arc<Mutex<Option<EngineSettings>>>,
    pub(crate) in_memory_profiles: Arc<Mutex<Option<ProfileStore>>>,
    pub(crate) in_memory_bench_cache: Arc<Mutex<Option<BenchCacheStore>>>,
    pub(crate) in_memory_scan_cache: Arc<Mutex<Option<ModelScanCacheStore>>>,
}

pub(crate) fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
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

    pub(crate) fn record_quarantine_notice(&self, notice: String) {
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

    pub(crate) fn quarantine_notices(&self) -> Vec<String> {
        lock_unpoisoned(&self.quarantine_notices).clone()
    }

    pub(crate) fn dismiss_quarantine_notices(&self) {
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

    pub(crate) fn save_settings_checked(&self, settings: &EngineSettings) -> Result<(), String> {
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

    pub(crate) fn save_profiles_checked(&self, store: &ProfileStore) -> Result<(), String> {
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

    pub(crate) fn load_bench_cache_checked(&self) -> BenchCacheStore {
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

    pub(crate) fn save_bench_cache_checked(&self, store: &BenchCacheStore) -> Result<(), String> {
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

    pub(crate) fn load_checkpoint_checked(&self) -> Option<TunerCheckpoint> {
        let (cp, warning) =
            TunerCheckpoint::load_or_quarantine(&self.paths.tuner_checkpoint_path());
        if let Some(msg) = warning {
            tracing::warn!("{msg}");
            self.record_quarantine_notice(msg);
        }
        cp
    }

    pub(crate) fn load_model_scan_cache_checked(&self) -> ModelScanCacheStore {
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

    pub(crate) fn save_model_scan_cache_checked(
        &self,
        store: &ModelScanCacheStore,
    ) -> Result<(), String> {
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
    pub(crate) fn probe_bench_cached(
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
    pub(crate) fn probe_ollama_version_cached(&self, binary_path: &Path) -> Option<String> {
        self.probe_ollama_version_cached_with_fn(binary_path, |bin| {
            probe_ollama_version(bin).ok().flatten()
        })
    }

    pub(crate) fn probe_ollama_version_cached_with_fn<F>(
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
    pub(crate) fn resolve_bench_cache_identity(
        &self,
        explicit_server_or_bench: Option<&Path>,
        server_probe: Option<&EngineProbeResult>,
    ) -> BenchCacheIdentity {
        let bench_probe = self.probe_bench_cached(explicit_server_or_bench);
        BenchCacheIdentity::from_probes(bench_probe.as_ref(), server_probe)
    }
}
