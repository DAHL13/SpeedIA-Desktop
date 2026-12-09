use serde::{Deserialize, Serialize};
use speedia_core::hardware::{RamHardwareDetails, SystemGpuInfo};
pub use speedia_core::restore::ProcessPriority;

use crate::PlatformError;

/// Current host power source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerSource {
    /// Connected to mains power.
    Ac,
    /// Running on battery.
    Battery,
    /// Power source could not be determined.
    Unknown,
}

/// Operating system power plan descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PowerPlan {
    pub id: String,
    pub name: String,
}

/// Abstraction over all OS-specific capabilities (power, process priority, system tray).
pub trait Platform: Send + Sync {
    /// Short lowercase identifier for this platform adapter (e.g., `"windows"`, `"linux"`, `"macos"`).
    fn name(&self) -> &'static str;

    /// Returns whether this operating system is actively supported by SpeedIA.
    fn is_supported(&self) -> bool;

    /// Returns whether system tray integration is supported on this platform.
    fn supports_tray(&self) -> bool;

    /// Queries whether the host is running on AC power or battery.
    fn power_source(&self) -> Result<PowerSource, PlatformError>;

    /// Reads the currently active OS power plan.
    fn active_power_plan(&self) -> Result<PowerPlan, PlatformError>;

    /// Lists available OS power plans.
    fn list_power_plans(&self) -> Result<Vec<PowerPlan>, PlatformError>;

    /// Switches the active OS power plan to `plan_id`.
    fn set_power_plan(&self, plan_id: &str) -> Result<(), PlatformError>;

    /// Returns the identifier of a high-performance power plan if one exists on the system.
    fn high_performance_plan_id(&self) -> Result<Option<String>, PlatformError>;

    /// Adjusts the scheduling priority of a running process.
    fn set_process_priority(
        &self,
        pid: u32,
        priority: ProcessPriority,
    ) -> Result<(), PlatformError>;

    /// Reads the current scheduling priority of a running process.
    fn process_priority(&self, pid: u32) -> Result<ProcessPriority, PlatformError>;

    /// Returns whether an OS process with `pid` is currently alive.
    fn is_process_running(&self, pid: u32) -> bool;

    /// Reads physical RAM hardware metadata (speed, channels, memory type) from the OS.
    fn ram_hardware_details(&self) -> Result<RamHardwareDetails, PlatformError>;

    /// Lists GPUs reported by the OS graphics subsystem for integrated/dedicated classification.
    fn system_gpus(&self) -> Result<Vec<SystemGpuInfo>, PlatformError>;
}
