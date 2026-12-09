use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::EngineError;

/// Default loopback host enforced by SpeedIA security rules.
pub const DEFAULT_HOST: &str = "127.0.0.1";

/// Default local server port for inference engines.
pub const DEFAULT_PORT: u16 = 8080;

/// Supported inference engine backends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineKind {
    LlamaCpp,
    Ollama,
}

/// Lifecycle state reported by an [`Engine`] implementation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum EngineStatus {
    Stopped,
    Starting,
    Running { pid: Option<u32>, endpoint: String },
    Unhealthy { reason: String },
    Failed { reason: String },
}

/// Runtime capabilities probed from an installed engine binary.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineCapabilities {
    pub version: Option<String>,
    pub supported_flags: Vec<String>,
    pub backends: Vec<String>,
}

/// Request parameters passed to [`Engine::build_command`] and [`Engine::start`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineLaunchRequest {
    pub model_path: PathBuf,
    pub host: String,
    pub port: u16,
    pub extra_args: Vec<String>,
}

impl EngineLaunchRequest {
    /// Creates a new launch request targeting loopback `127.0.0.1:8080`.
    pub fn new(model_path: impl Into<PathBuf>) -> Self {
        Self {
            model_path: model_path.into(),
            host: DEFAULT_HOST.to_owned(),
            port: DEFAULT_PORT,
            extra_args: Vec::new(),
        }
    }

    /// Validates that the endpoint stays strictly on loopback and uses a non-zero port.
    pub fn validate(&self) -> Result<(), EngineError> {
        let host = self.host.trim();
        let is_loopback = matches!(host, "127.0.0.1" | "localhost" | "::1");
        if !is_loopback {
            return Err(EngineError::InvalidConfig(format!(
                "engine host must be loopback (127.0.0.1, localhost, or ::1), got '{host}'"
            )));
        }
        if self.port == 0 {
            return Err(EngineError::InvalidConfig(
                "engine port must be greater than 0".to_owned(),
            ));
        }
        Ok(())
    }
}

/// Abstraction over local AI inference engines (e.g., `llama.cpp`, and later `Ollama`).
pub trait Engine: Send + Sync {
    /// Stable identifier for this engine implementation (e.g., `"llama_cpp"`).
    fn id(&self) -> &'static str;

    /// High-level engine family.
    fn kind(&self) -> EngineKind;

    /// Discovers installed binary metadata, version, and supported CLI flags.
    fn probe(&self) -> Result<EngineCapabilities, EngineError>;

    /// Builds the exact command arguments for launching the engine without side effects.
    fn build_command(&self, request: &EngineLaunchRequest) -> Result<Vec<String>, EngineError>;

    /// Starts the engine process with the given launch request.
    fn start(&mut self, request: &EngineLaunchRequest) -> Result<(), EngineError>;

    /// Stops the currently running engine process cleanly.
    fn stop(&mut self) -> Result<(), EngineError>;

    /// Returns the current lifecycle status of the engine.
    fn status(&self) -> EngineStatus;
}
