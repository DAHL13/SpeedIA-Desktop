//! `Engine` trait adapter for `llama.cpp` backed by [`EngineManager`].

use std::path::PathBuf;

use speedia_core::engine_config::EngineConfig;

use crate::EngineError;
use crate::discovery::{ApprovedEngineBinary, resolve_active_server_binary};
use crate::manager::{EngineManager, LifecycleOptions};
use crate::paths::SpeediaPaths;
use crate::probe::probe_llama_server_approved;
use crate::traits::{Engine, EngineCapabilities, EngineKind, EngineLaunchRequest, EngineStatus};

/// Object-safe `Engine` implementation controlling `llama-server`.
#[derive(Debug)]
pub struct LlamaCppEngine {
    manager: EngineManager,
    explicit_binary: Option<PathBuf>,
}

impl LlamaCppEngine {
    /// Creates a new `LlamaCppEngine` using standard/portable [`SpeediaPaths`].
    pub fn new(paths: SpeediaPaths, explicit_binary: Option<PathBuf>) -> Self {
        Self {
            manager: EngineManager::new(paths),
            explicit_binary,
        }
    }

    /// Exposes the underlying [`EngineManager`] for log inspection and rich snapshots.
    pub fn manager(&self) -> &EngineManager {
        &self.manager
    }

    fn resolve_binary(&self) -> Result<PathBuf, EngineError> {
        resolve_active_server_binary(self.manager.paths(), self.explicit_binary.as_deref())
    }

    fn request_to_config(request: &EngineLaunchRequest) -> EngineConfig {
        let mut cfg = EngineConfig::new(request.model_path.to_string_lossy().into_owned());
        cfg.host = request.host.clone();
        cfg.port = request.port;
        cfg
    }
}

impl Engine for LlamaCppEngine {
    fn id(&self) -> &'static str {
        "llama_cpp"
    }

    fn kind(&self) -> EngineKind {
        EngineKind::LlamaCpp
    }

    fn probe(&self) -> Result<EngineCapabilities, EngineError> {
        let binary = self.resolve_binary()?;
        let approved = ApprovedEngineBinary::verify(self.manager.paths(), &binary)?;
        let probed = probe_llama_server_approved(&approved)?;
        Ok(EngineCapabilities {
            version: probed.version,
            supported_flags: probed.supported_flags.flags.into_iter().collect(),
            backends: probed.backends,
        })
    }

    fn build_command(&self, request: &EngineLaunchRequest) -> Result<Vec<String>, EngineError> {
        request.validate()?;
        let binary = self.resolve_binary()?;
        let cfg = Self::request_to_config(request);
        let built = self.manager.preview_command(&binary, &cfg)?;
        Ok(built.args)
    }

    fn start(&mut self, request: &EngineLaunchRequest) -> Result<(), EngineError> {
        request.validate()?;
        let binary = self.resolve_binary()?;
        let cfg = Self::request_to_config(request);
        self.manager
            .start(&binary, cfg, LifecycleOptions::default())?;
        Ok(())
    }

    fn stop(&mut self) -> Result<(), EngineError> {
        self.manager.stop()?;
        Ok(())
    }

    fn status(&self) -> EngineStatus {
        self.manager.snapshot().status
    }
}
