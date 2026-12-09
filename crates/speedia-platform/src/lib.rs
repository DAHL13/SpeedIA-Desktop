//! Cross-platform OS abstraction for SpeedIA.

pub mod error;
pub mod hardware;
pub mod linux;
pub mod macos;
pub mod traits;
pub mod windows;

pub use error::PlatformError;
pub use hardware::detect_hardware;
pub use linux::LinuxPlatform;
pub use macos::MacOsPlatform;
pub use traits::{Platform, PowerPlan, PowerSource, ProcessPriority};
pub use windows::WindowsPlatform;

use speedia_core::hardware::{RamHardwareDetails, SystemGpuInfo};

/// Fallback adapter for operating systems other than Windows, Linux, and macOS.
#[derive(Debug, Default, Clone, Copy)]
pub struct UnsupportedPlatform;

impl Platform for UnsupportedPlatform {
    fn name(&self) -> &'static str {
        "unsupported"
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

/// Returns the platform adapter matching the current target operating system.
pub fn current_platform() -> Box<dyn Platform> {
    #[cfg(target_os = "windows")]
    {
        Box::new(WindowsPlatform::new())
    }
    #[cfg(target_os = "linux")]
    {
        Box::new(LinuxPlatform::new())
    }
    #[cfg(target_os = "macos")]
    {
        Box::new(MacOsPlatform::new())
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    {
        Box::new(UnsupportedPlatform)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_all_unsupported(platform: &dyn Platform, expected_name: &'static str) {
        assert_eq!(platform.name(), expected_name);
        assert!(!platform.is_supported());
        assert!(!platform.supports_tray());
        assert_eq!(
            platform.power_source(),
            Err(PlatformError::Unsupported {
                platform: expected_name,
                operation: "power_source",
            })
        );
        assert_eq!(
            platform.active_power_plan(),
            Err(PlatformError::Unsupported {
                platform: expected_name,
                operation: "active_power_plan",
            })
        );
        assert_eq!(
            platform.set_power_plan("any"),
            Err(PlatformError::Unsupported {
                platform: expected_name,
                operation: "set_power_plan",
            })
        );
        assert_eq!(
            platform.high_performance_plan_id(),
            Err(PlatformError::Unsupported {
                platform: expected_name,
                operation: "high_performance_plan_id",
            })
        );
        assert_eq!(
            platform.set_process_priority(1, ProcessPriority::AboveNormal),
            Err(PlatformError::Unsupported {
                platform: expected_name,
                operation: "set_process_priority",
            })
        );
        assert_eq!(
            platform.ram_hardware_details(),
            Err(PlatformError::Unsupported {
                platform: expected_name,
                operation: "ram_hardware_details",
            })
        );
        assert_eq!(
            platform.system_gpus(),
            Err(PlatformError::Unsupported {
                platform: expected_name,
                operation: "system_gpus",
            })
        );
    }

    #[test]
    fn windows_platform_exposes_stage1_queries_and_stage3_stubs() {
        let win = WindowsPlatform::new();
        assert_eq!(win.name(), "windows");
        assert!(win.is_supported());
        assert!(win.supports_tray());

        #[cfg(target_os = "windows")]
        {
            assert!(win.power_source().is_ok());
            assert!(win.ram_hardware_details().is_ok());
            assert!(win.system_gpus().is_ok());
        }
        #[cfg(not(target_os = "windows"))]
        {
            assert!(matches!(
                win.power_source(),
                Err(PlatformError::Unsupported { .. })
            ));
        }

        assert_eq!(
            win.active_power_plan(),
            Err(PlatformError::NotImplemented {
                platform: "windows",
                operation: "active_power_plan",
            })
        );
        assert_eq!(
            win.set_power_plan("scheme-guid"),
            Err(PlatformError::NotImplemented {
                platform: "windows",
                operation: "set_power_plan",
            })
        );
        assert_eq!(
            win.high_performance_plan_id(),
            Err(PlatformError::NotImplemented {
                platform: "windows",
                operation: "high_performance_plan_id",
            })
        );
        assert_eq!(
            win.set_process_priority(1234, ProcessPriority::High),
            Err(PlatformError::NotImplemented {
                platform: "windows",
                operation: "set_process_priority",
            })
        );
    }

    #[test]
    fn detect_hardware_produces_valid_fingerprint_without_panicking() {
        let current = current_platform();
        let fp = detect_hardware(current.as_ref(), None);
        fp.validate().expect("valid hardware schema");
        assert!(fp.cpu.logical_cores.as_option().copied().unwrap_or(0) > 0);
        assert!(fp.ram.total_bytes.as_option().copied().unwrap_or(0) > 0);
        assert!(fp.ram.available_bytes.as_option().copied().unwrap_or(0) > 0);

        let fallback = detect_hardware(&UnsupportedPlatform, None);
        fallback.validate().expect("valid fallback schema");
        assert!(!fallback.power.is_known());
        assert!(!fallback.ram.speed_mts.is_known());
    }

    #[test]
    fn linux_and_macos_platforms_return_unsupported() {
        assert_all_unsupported(&LinuxPlatform::new(), "linux");
        assert_all_unsupported(&MacOsPlatform::new(), "macos");
        assert_all_unsupported(&UnsupportedPlatform, "unsupported");
    }

    #[test]
    fn current_platform_matches_compile_target() {
        let current = current_platform();
        #[cfg(target_os = "windows")]
        assert_eq!(current.name(), "windows");
        #[cfg(target_os = "linux")]
        assert_eq!(current.name(), "linux");
        #[cfg(target_os = "macos")]
        assert_eq!(current.name(), "macos");
    }
}
