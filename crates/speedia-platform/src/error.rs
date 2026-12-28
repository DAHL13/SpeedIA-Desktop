use thiserror::Error;

/// Errors returned by OS-specific [`crate::Platform`] implementations.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum PlatformError {
    /// The current operating system does not support this operation yet.
    #[error("operation '{operation}' is not supported on platform '{platform}'")]
    Unsupported {
        platform: &'static str,
        operation: &'static str,
    },

    /// Operation is planned for this platform but still a stub in the current stage.
    #[error("operation '{operation}' is not yet implemented on platform '{platform}'")]
    NotImplemented {
        platform: &'static str,
        operation: &'static str,
    },

    /// An underlying OS command or API call failed.
    #[error("platform command failed: {0}")]
    CommandFailed(String),

    /// Platform state or input is invalid.
    #[error("invalid platform state: {0}")]
    InvalidState(String),

    /// Another SpeedIA instance already holds the single-instance lock.
    #[error("{0}")]
    InstanceAlreadyRunning(String),
}
