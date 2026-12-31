//! Inference engine abstraction for SpeedIA (`llama.cpp` and `Ollama`).

pub mod bench;
pub mod discovery;
pub mod download;
pub mod error;
pub mod job_object;
pub mod llama_cpp;
pub mod logs;
pub(crate) mod loopback_http;
pub mod manager;
pub mod ollama;
pub mod paths;
pub mod probe;
pub mod telemetry;
pub mod traits;

pub use bench::{
    BenchBinaryProbe, BenchCacheIdentity, BenchCacheQuery, BuiltinProfileResolution,
    BuiltinProfileResolutionRequest, BuiltinProfileSource, CachedReportLookupResult,
    LlamaBenchDriver, PartialCacheNotice, find_cached_tuner_report_for_paths, probe_llama_bench,
    probe_llama_bench_approved, resolve_approved_bench_binary, resolve_bench_binary,
    resolve_bench_cache_identity, resolve_builtin_profiles_with_cache, run_autotune_with_engine,
    run_autotune_with_engine_and_io_lock,
};
pub use discovery::{
    ApprovedEngineBinary, DiscoveredEngine, ENGINE_SETTINGS_SCHEMA_V1, EngineSettings,
    EngineSource, MAX_ENGINE_SETTINGS_BYTES, MAX_IDLE_TIMEOUT_SECS, MAX_RESTART_ATTEMPTS,
    discover_engines, load_settings, load_settings_or_quarantine, resolve_active_server_binary,
    resolve_server_binary, save_settings, server_exe_name, validate_local_path,
    verify_engine_execution_allowed,
};
pub use download::{
    ALLOWED_GITHUB_HOSTS, CompanionAsset, EngineBackend, GithubAsset, GithubRelease,
    INSTALLED_ENGINES_SCHEMA_V1, InstalledEngineEntry, InstalledEngineManifest,
    LLAMA_RELEASES_API_URL, ReleaseAssetOption, ReleaseCatalog, TargetArch, TargetOs,
    accept_installed_engine, download_and_install_asset, ensure_allowed_github_url,
    ensure_https_url, ensure_llama_release_download_url, fetch_llama_release_catalog,
    list_compatible_assets, load_installed_manifest, parse_sha256_digest, save_installed_manifest,
    select_asset_for_backend, validate_asset_name, validate_release_tag,
    verify_downloaded_bytes_and_hash,
};
pub use error::EngineError;
pub use job_object::ProcessJobGuard;
pub use llama_cpp::LlamaCppEngine;
pub use logs::{EngineLogStore, LogEntry, LogSnapshot, LogStream};
pub use manager::{
    AutoRestartConfig, ENGINE_SESSION_SCHEMA_V1, EngineManager, EngineNoteCode,
    EngineRuntimeSnapshot, EngineSessionBridgeFile, HealthCheckResult, LifecycleOptions,
    MAX_ENGINE_SESSION_BYTES, MAX_RESTART_BACKOFF_MS, MAX_STARTUP_TIMEOUT_SECS,
    MIN_RESTART_BACKOFF_MS, MIN_STARTUP_TIMEOUT_SECS, check_llama_health, check_llama_slots_busy,
    is_engine_session_file_present, remove_engine_session_file, write_engine_session_file,
};
pub use ollama::{
    DEFAULT_OLLAMA_PORT, MAX_OLLAMA_API_BYTES, MAX_OLLAMA_MODEL_NAME_LEN, OllamaEngine,
    OllamaEnvBuildResult, OllamaModelInfo, OllamaModelOptions, OllamaModelSource,
    OllamaProbeResult, OllamaRunningModel, build_ollama_env, check_ollama_health,
    default_ollama_models_dir, discover_local_ollama_models, discover_ollama_binary,
    fetch_ollama_models, fetch_ollama_running_models, format_manifest_model_name,
    format_ollama_command_preview, ollama_exe_name, parse_ollama_ps_json, parse_ollama_tags_json,
    parse_ollama_version, preload_ollama_model, probe_ollama_binary, probe_ollama_version,
    resolve_ollama_binary, select_home_dir_for_os, unload_ollama_model, validate_ollama_model_name,
};
pub use paths::{
    PORTABLE_FLAG_FILE, SpeediaPaths, detect_local_router_in_dir, detect_local_router_installed,
    save_hw_profile,
};
pub use probe::{
    EngineFitCapability, EngineProbeResult, discover_llama_binary, discover_llama_binary_for_paths,
    probe_engine_devices, probe_engine_devices_approved, probe_engine_devices_for_paths,
    probe_fit_capability, probe_fit_capability_approved, probe_llama_server,
    probe_llama_server_approved, probe_llama_server_for_paths,
};
pub use telemetry::{
    DEFAULT_TELEMETRY_INTERVAL, TelemetryListener, TelemetrySample, TelemetrySampler,
    TelemetrySnapshot, build_strict_loopback_metrics_url, is_engine_status_active,
};
pub use traits::{
    DEFAULT_HOST, DEFAULT_PORT, Engine, EngineCapabilities, EngineKind, EngineLaunchRequest,
    EngineStatus,
};

#[cfg(test)]
mod tests {
    use super::*;

    struct MockEngine {
        status: EngineStatus,
    }

    impl MockEngine {
        fn new() -> Self {
            Self {
                status: EngineStatus::Stopped,
            }
        }
    }

    impl Engine for MockEngine {
        fn id(&self) -> &'static str {
            "mock_llama"
        }

        fn kind(&self) -> EngineKind {
            EngineKind::LlamaCpp
        }

        fn probe(&self) -> Result<EngineCapabilities, EngineError> {
            Ok(EngineCapabilities {
                version: Some("0.0.0-mock".to_owned()),
                supported_flags: vec!["--host".to_owned(), "--port".to_owned()],
                backends: vec!["cpu".to_owned()],
            })
        }

        fn build_command(&self, request: &EngineLaunchRequest) -> Result<Vec<String>, EngineError> {
            request.validate()?;
            let cmd = vec![
                "llama-server".to_owned(),
                "-m".to_owned(),
                request.model_path.to_string_lossy().into_owned(),
                "--host".to_owned(),
                request.host.clone(),
                "--port".to_owned(),
                request.port.to_string(),
            ];
            Ok(cmd)
        }

        fn start(&mut self, request: &EngineLaunchRequest) -> Result<(), EngineError> {
            request.validate()?;
            if matches!(self.status, EngineStatus::Running { .. }) {
                return Err(EngineError::AlreadyRunning {
                    engine: self.id().to_owned(),
                });
            }
            self.status = EngineStatus::Running {
                pid: Some(4242),
                endpoint: format!("http://{}:{}", request.host, request.port),
            };
            Ok(())
        }

        fn stop(&mut self) -> Result<(), EngineError> {
            if self.status == EngineStatus::Stopped {
                return Err(EngineError::NotRunning {
                    engine: self.id().to_owned(),
                });
            }
            self.status = EngineStatus::Stopped;
            Ok(())
        }

        fn status(&self) -> EngineStatus {
            self.status.clone()
        }
    }

    #[test]
    fn engine_trait_is_object_safe_and_manages_lifecycle() {
        let mut engine: Box<dyn Engine> = Box::new(MockEngine::new());
        assert_eq!(engine.id(), "mock_llama");
        assert_eq!(engine.kind(), EngineKind::LlamaCpp);
        assert_eq!(engine.status(), EngineStatus::Stopped);

        let req = EngineLaunchRequest::new("models/demo.gguf");
        let cmd = engine.build_command(&req).expect("build command");
        assert_eq!(
            cmd,
            vec![
                "llama-server",
                "-m",
                "models/demo.gguf",
                "--host",
                "127.0.0.1",
                "--port",
                "8080",
            ]
        );

        engine.start(&req).expect("start mock engine");
        assert_eq!(
            engine.status(),
            EngineStatus::Running {
                pid: Some(4242),
                endpoint: "http://127.0.0.1:8080".to_owned(),
            }
        );
        assert_eq!(
            engine.start(&req),
            Err(EngineError::AlreadyRunning {
                engine: "mock_llama".to_owned(),
            })
        );

        engine.stop().expect("stop mock engine");
        assert_eq!(engine.status(), EngineStatus::Stopped);
        assert_eq!(
            engine.stop(),
            Err(EngineError::NotRunning {
                engine: "mock_llama".to_owned(),
            })
        );
    }

    #[test]
    fn launch_request_enforces_loopback_and_nonzero_port() {
        let ok_req = EngineLaunchRequest::new("model.gguf");
        assert_eq!(ok_req.validate(), Ok(()));

        for forbidden in ["0.0.0.0", "localhost", "::1"] {
            let mut bad_host = EngineLaunchRequest::new("model.gguf");
            bad_host.host = forbidden.to_owned();
            assert!(
                matches!(bad_host.validate(), Err(EngineError::InvalidConfig(_))),
                "host '{forbidden}' must be rejected"
            );
        }

        let mut zero_port = EngineLaunchRequest::new("model.gguf");
        zero_port.port = 0;
        assert!(matches!(
            zero_port.validate(),
            Err(EngineError::InvalidConfig(_))
        ));
    }
}
