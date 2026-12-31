//! Process lifecycle, health checks, auto-restart, and idle model unloading for `llama-server`.

mod api_key;
mod health;
mod lifecycle;
mod process;
mod session_bridge;
mod supervisor;
#[cfg(test)]
mod tests;
mod types;

pub use self::health::{check_llama_health, check_llama_slots_busy};
pub use self::lifecycle::EngineManager;
pub use self::session_bridge::{
    ENGINE_SESSION_SCHEMA_V1, EngineSessionBridgeFile, MAX_ENGINE_SESSION_BYTES,
    is_engine_session_file_present, remove_engine_session_file, write_engine_session_file,
};
pub use self::types::{
    AutoRestartConfig, EngineNoteCode, EngineRuntimeSnapshot, HealthCheckResult, LifecycleOptions,
    MAX_RESTART_BACKOFF_MS, MAX_STARTUP_TIMEOUT_SECS, MIN_RESTART_BACKOFF_MS,
    MIN_STARTUP_TIMEOUT_SECS,
};
