use thiserror::Error;

/// Errors returned by inference [`crate::Engine`] implementations.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum EngineError {
    /// Engine binary or installation could not be located.
    #[error("engine '{engine}' was not found")]
    NotFound { engine: String },

    /// Attempted to start an engine that is already running.
    #[error("engine '{engine}' is already running")]
    AlreadyRunning { engine: String },

    /// Attempted to stop or query an engine that is not running.
    #[error("engine '{engine}' is not running")]
    NotRunning { engine: String },

    /// Engine launch configuration is invalid.
    #[error("invalid engine configuration: {0}")]
    InvalidConfig(String),

    /// Runtime failure while probing, starting, or stopping the engine.
    #[error("engine runtime error: {0}")]
    Runtime(String),

    /// The engine does not support the requested operation.
    #[error("operation '{operation}' is not supported by engine '{engine}'")]
    Unsupported {
        engine: String,
        operation: &'static str,
    },
}
