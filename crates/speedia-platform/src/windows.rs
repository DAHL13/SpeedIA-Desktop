use crate::{Platform, PlatformError, PowerPlan, PowerSource, ProcessPriority};

/// Windows platform adapter (Stage 0 stubs; implemented in Stages 1 and 3).
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsPlatform;

impl WindowsPlatform {
    /// Creates a new Windows platform adapter.
    pub fn new() -> Self {
        Self
    }
}

impl Platform for WindowsPlatform {
    fn name(&self) -> &'static str {
        "windows"
    }

    fn is_supported(&self) -> bool {
        true
    }

    fn supports_tray(&self) -> bool {
        true
    }

    fn power_source(&self) -> Result<PowerSource, PlatformError> {
        Err(PlatformError::NotImplemented {
            platform: self.name(),
            operation: "power_source",
        })
    }

    fn active_power_plan(&self) -> Result<PowerPlan, PlatformError> {
        Err(PlatformError::NotImplemented {
            platform: self.name(),
            operation: "active_power_plan",
        })
    }

    fn set_power_plan(&self, _plan_id: &str) -> Result<(), PlatformError> {
        Err(PlatformError::NotImplemented {
            platform: self.name(),
            operation: "set_power_plan",
        })
    }

    fn high_performance_plan_id(&self) -> Result<Option<String>, PlatformError> {
        Err(PlatformError::NotImplemented {
            platform: self.name(),
            operation: "high_performance_plan_id",
        })
    }

    fn set_process_priority(
        &self,
        _pid: u32,
        _priority: ProcessPriority,
    ) -> Result<(), PlatformError> {
        Err(PlatformError::NotImplemented {
            platform: self.name(),
            operation: "set_process_priority",
        })
    }
}
