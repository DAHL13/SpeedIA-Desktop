//! Process lifecycle, health checks, auto-restart, and idle model unloading for `llama-server`.

mod api_key;
mod health;
mod lifecycle;
mod process;
mod supervisor;
#[cfg(test)]
mod tests;
mod types;

pub use self::health::{check_llama_health, check_llama_slots_busy};
pub use self::lifecycle::EngineManager;
pub use self::types::{
    AutoRestartConfig, EngineNoteCode, EngineRuntimeSnapshot, HealthCheckResult, LifecycleOptions,
    MAX_RESTART_BACKOFF_MS, MAX_STARTUP_TIMEOUT_SECS, MIN_RESTART_BACKOFF_MS,
    MIN_STARTUP_TIMEOUT_SECS,
};
