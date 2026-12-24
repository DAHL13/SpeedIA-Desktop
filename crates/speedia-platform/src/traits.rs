use serde::{Deserialize, Serialize};
use speedia_core::hardware::{RamHardwareDetails, SystemGpuInfo};
pub use speedia_core::restore::ProcessPriority;
use speedia_core::telemetry::{HardwareTelemetrySample, TelemetryUnavailableCode};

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
    /// `true` when the OS reports this profile as degraded (e.g., Linux `powerprofilesctl` `Degraded:`).
    #[serde(default)]
    pub degraded: bool,
}

/// Immutable OS-level identity of a running process used to guard against PID recycling.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessIdentity {
    pub pid: u32,
    /// Process creation timestamp in 100-nanosecond ticks (Win32 `FILETIME` / platform epoch).
    pub created_at_100ns: u64,
    /// Full executable image path (or normalized name) reported by the OS.
    pub image_name: Option<String>,
}

/// Compares two OS executable image paths/names for identity verification.
pub fn process_image_matches(actual: &str, expected: &str) -> bool {
    let a = actual.trim();
    let e = expected.trim();
    if a.is_empty() || e.is_empty() {
        return false;
    }
    if cfg!(target_os = "windows") {
        a.eq_ignore_ascii_case(e)
    } else {
        a == e
    }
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

    /// Selects a high-performance power plan ID from a pre-fetched slice of plans without
    /// spawning another OS query when supported by the platform adapter.
    fn select_high_performance_from_plans(&self, plans: &[PowerPlan]) -> Option<String> {
        if plans.is_empty() {
            return None;
        }
        self.high_performance_plan_id().ok().flatten()
    }

    /// Returns whether the current process has OS permission to elevate engine scheduling priority
    /// above `Normal` (e.g., always `true` on Windows; checks `geteuid == 0` / `RLIMIT_NICE` on Unix).
    fn can_elevate_process_priority(&self) -> bool {
        true
    }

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

    /// Queries the immutable creation timestamp and executable image of a live process.
    fn process_identity(&self, pid: u32) -> Option<ProcessIdentity> {
        let _ = pid;
        None
    }

    /// Returns `true` only if `pid` is currently alive AND matches any recorded process identity
    /// (`created_at_100ns` and/or `image_name`), defeating OS PID reuse false positives.
    fn is_matching_process_running(
        &self,
        pid: u32,
        expected_created_at_100ns: Option<u64>,
        expected_image_name: Option<&str>,
    ) -> bool {
        if pid == 0 {
            return false;
        }
        match (expected_created_at_100ns, expected_image_name) {
            (None, None) => self.is_process_running(pid),
            (exp_ts, exp_img) => {
                let Some(actual) = self.process_identity(pid) else {
                    return false;
                };
                if let Some(ts) = exp_ts
                    && actual.created_at_100ns != ts
                {
                    return false;
                }
                if let Some(expected_img) = exp_img {
                    let Some(actual_img) = actual.image_name.as_deref() else {
                        return false;
                    };
                    if !process_image_matches(actual_img, expected_img) {
                        return false;
                    }
                }
                true
            }
        }
    }

    /// Reads physical RAM hardware metadata (speed, channels, memory type) from the OS.
    fn ram_hardware_details(&self) -> Result<RamHardwareDetails, PlatformError>;

    /// Lists GPUs reported by the OS graphics subsystem for integrated/dedicated classification.
    fn system_gpus(&self) -> Result<Vec<SystemGpuInfo>, PlatformError>;

    /// Reads best-effort GPU utilization, VRAM usage, and temperature telemetry without
    /// requiring administrator permissions. Never fails; unavailable sensors return `Detected::Unknown`.
    fn hardware_telemetry(&self) -> HardwareTelemetrySample {
        HardwareTelemetrySample::all_unavailable(
            "GPU and temperature telemetry is not supported on this platform yet.",
            TelemetryUnavailableCode::PlatformUnsupported,
        )
    }
}
