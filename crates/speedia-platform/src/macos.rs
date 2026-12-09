use speedia_core::hardware::{RamHardwareDetails, SystemGpuInfo};

use crate::{Platform, PlatformError, PowerPlan, PowerSource, ProcessPriority};

/// macOS platform adapter (unsupported until Stage 8).
#[derive(Debug, Default, Clone, Copy)]
pub struct MacOsPlatform;

impl MacOsPlatform {
    /// Creates a new macOS platform adapter.
    pub fn new() -> Self {
        Self
    }
}

impl Platform for MacOsPlatform {
    fn name(&self) -> &'static str {
        "macos"
    }

    fn is_supported(&self) -> bool {
        false
    }

    fn supports_tray(&self) -> bool {
        false
    }

    fn power_source(&self) -> Result<PowerSource, PlatformError> {
        Err(PlatformError::Unsupported {
            platform: self.name(),
            operation: "power_source",
        })
    }

    fn active_power_plan(&self) -> Result<PowerPlan, PlatformError> {
        Err(PlatformError::Unsupported {
            platform: self.name(),
            operation: "active_power_plan",
        })
    }

    fn set_power_plan(&self, _plan_id: &str) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported {
            platform: self.name(),
            operation: "set_power_plan",
        })
    }

    fn high_performance_plan_id(&self) -> Result<Option<String>, PlatformError> {
        Err(PlatformError::Unsupported {
            platform: self.name(),
            operation: "high_performance_plan_id",
        })
    }

    fn set_process_priority(
        &self,
        _pid: u32,
        _priority: ProcessPriority,
    ) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported {
            platform: self.name(),
            operation: "set_process_priority",
        })
    }

    fn ram_hardware_details(&self) -> Result<RamHardwareDetails, PlatformError> {
        Err(PlatformError::Unsupported {
            platform: self.name(),
            operation: "ram_hardware_details",
        })
    }

    fn system_gpus(&self) -> Result<Vec<SystemGpuInfo>, PlatformError> {
        Err(PlatformError::Unsupported {
            platform: self.name(),
            operation: "system_gpus",
        })
    }
}
