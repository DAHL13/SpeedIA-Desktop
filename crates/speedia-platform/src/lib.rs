//! Cross-platform OS abstraction for SpeedIA.

pub mod error;
pub mod linux;
pub mod macos;
pub mod traits;
pub mod windows;

pub use error::PlatformError;
pub use linux::LinuxPlatform;
pub use macos::MacOsPlatform;
pub use traits::{Platform, PowerPlan, PowerSource, ProcessPriority};
pub use windows::WindowsPlatform;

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
    }

    #[test]
    fn windows_platform_exposes_stage0_stubs() {
        let win = WindowsPlatform::new();
        assert_eq!(win.name(), "windows");
        assert!(win.is_supported());
        assert!(win.supports_tray());
        assert_eq!(
            win.power_source(),
            Err(PlatformError::NotImplemented {
                platform: "windows",
                operation: "power_source",
            })
        );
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
