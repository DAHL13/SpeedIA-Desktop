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

    /// Downloaded asset failed HTTPS, size, checksum, or archive safety checks.
    #[error("verification failed: {0}")]
    VerificationFailed(String),

    /// Attempted to execute a downloaded binary without explicit user acceptance.
    #[error("downloaded engine '{path}' must be accepted by the user before execution")]
    NotAccepted { path: String },

    /// Persisted state file uses a newer schema created by a newer SpeedIA version (Decision D18).
    #[error(
        "state file '{file_name}' was created by a newer version of SpeedIA (found schema '{found}', expected '{expected}'); leaving it untouched"
    )]
    NewerSchema {
        file_name: String,
        expected: String,
        found: String,
    },
}
