use thiserror::Error;

/// Errors produced by pure domain and schema validation logic in `speedia-core`.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum CoreError {
    /// Persisted JSON schema identifier does not match the expected version.
    #[error("invalid schema: expected '{expected}', found '{found}'")]
    InvalidSchema { expected: String, found: String },

    /// Domain validation failed.
    #[error("validation error: {0}")]
    Validation(String),

    /// JSON serialization or deserialization failed.
    #[error("serialization error: {0}")]
    Serialization(String),

    /// GGUF header or metadata parsing failed.
    #[error("gguf parse error: {0}")]
    Gguf(String),

    /// Filesystem or stream I/O failed.
    #[error("io error: {0}")]
    Io(String),
}

impl From<serde_json::Error> for CoreError {
    fn from(err: serde_json::Error) -> Self {
        Self::Serialization(err.to_string())
    }
}

impl From<std::io::Error> for CoreError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err.to_string())
    }
}
