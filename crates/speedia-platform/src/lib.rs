//! Cross-platform OS abstraction and Section 6.4 system safety orchestration for SpeedIA.

pub mod error;
pub mod hardware;
pub mod instance_lock;
pub mod linux;
pub mod macos;
pub mod mock;
pub mod safety;
pub mod traits;
pub mod windows;

pub use error::PlatformError;
pub use hardware::detect_hardware;
pub use instance_lock::{InstanceLock, JournalFileLock};
pub use linux::LinuxPlatform;
pub use macos::MacOsPlatform;
pub use mock::{MockPlatform, MockPlatformCall};
pub use safety::{
    RecoveryReport, RestoreReport, RestoredActionSummary, SystemGuard, SystemSafetySnapshot,
    SystemTuningOutcome,
};
pub use traits::{Platform, PowerPlan, PowerSource, ProcessIdentity, ProcessPriority};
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

    fn list_power_plans(&self) -> Result<Vec<PowerPlan>, PlatformError> {
        Err(PlatformError::Unsupported {
            platform: self.name(),
            operation: "list_power_plans",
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

    fn process_priority(&self, _pid: u32) -> Result<ProcessPriority, PlatformError> {
        Err(PlatformError::Unsupported {
            platform: self.name(),
            operation: "process_priority",
        })
    }

    fn is_process_running(&self, _pid: u32) -> bool {
        false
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
            platform.list_power_plans(),
            Err(PlatformError::Unsupported {
                platform: expected_name,
                operation: "list_power_plans",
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
            platform.process_priority(1),
            Err(PlatformError::Unsupported {
                platform: expected_name,
                operation: "process_priority",
            })
        );
        assert!(!platform.is_process_running(1));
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
    fn windows_platform_implements_stage1_and_stage3_queries() {
        let win = WindowsPlatform::new();
        assert_eq!(win.name(), "windows");
        assert!(win.is_supported());
        assert!(win.supports_tray());

        #[cfg(target_os = "windows")]
        {
            assert!(win.power_source().is_ok());
            assert!(win.ram_hardware_details().is_ok());
            assert!(win.system_gpus().is_ok());

            let active = win.active_power_plan().expect("active power plan");
            assert!(windows::is_valid_power_guid(&active.id));
            let plans = win.list_power_plans().expect("list power plans");
            assert!(plans.iter().any(|p| p.id == active.id));
            assert!(win.high_performance_plan_id().is_ok());
            assert!(win.is_process_running(std::process::id()));

            // Spawn a short-lived dummy process to test live SetPriorityClass & GetPriorityClass.
            let mut child = std::process::Command::new("cmd")
                .args(["/C", "ping -n 10 127.0.0.1 >nul"])
                .spawn()
                .expect("spawn dummy cmd");
            let pid = child.id();
            assert!(win.is_process_running(pid));
            win.set_process_priority(pid, ProcessPriority::AboveNormal)
                .expect("set above normal");
            assert_eq!(
                win.process_priority(pid).expect("read priority"),
                ProcessPriority::AboveNormal
            );
            win.set_process_priority(pid, ProcessPriority::Normal)
                .expect("restore normal");
            assert_eq!(
                win.process_priority(pid).expect("read restored priority"),
                ProcessPriority::Normal
            );
            let _ = child.kill();
            let _ = child.wait();
            assert!(!win.is_process_running(pid));
        }
        #[cfg(not(target_os = "windows"))]
        {
            assert!(matches!(
                win.power_source(),
                Err(PlatformError::Unsupported { .. })
            ));
            assert!(matches!(
                win.active_power_plan(),
                Err(PlatformError::Unsupported { .. })
            ));
            assert!(matches!(
                win.list_power_plans(),
                Err(PlatformError::Unsupported { .. })
            ));
            assert!(matches!(
                win.set_power_plan("381b4222-f694-41f0-9685-ff5bb260df2e"),
                Err(PlatformError::Unsupported { .. })
            ));
            assert!(matches!(
                win.high_performance_plan_id(),
                Err(PlatformError::Unsupported { .. })
            ));
            assert!(matches!(
                win.set_process_priority(1234, ProcessPriority::High),
                Err(PlatformError::Unsupported { .. })
            ));
            assert!(matches!(
                win.process_priority(1234),
                Err(PlatformError::Unsupported { .. })
            ));
            assert!(!win.is_process_running(1234));
        }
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
    fn unsupported_platform_returns_unsupported() {
        assert_all_unsupported(&UnsupportedPlatform, "unsupported");
    }

    #[test]
    fn linux_platform_supports_live_or_cross_target_fallback() {
        let linux = LinuxPlatform::new();
        assert_eq!(linux.name(), "linux");
        assert!(linux.is_supported());
        assert!(linux.supports_tray());

        #[cfg(target_os = "linux")]
        {
            assert!(linux.power_source().is_ok());
            assert!(linux.ram_hardware_details().is_ok());
            assert!(linux.system_gpus().is_ok());
            assert!(linux.is_process_running(std::process::id()));
            assert!(linux.process_identity(std::process::id()).is_some());
        }
        #[cfg(not(target_os = "linux"))]
        {
            assert!(matches!(
                linux.power_source(),
                Err(PlatformError::Unsupported {
                    platform: "linux",
                    operation: "power_source"
                })
            ));
            assert!(matches!(
                linux.active_power_plan(),
                Err(PlatformError::Unsupported {
                    platform: "linux",
                    operation: "active_power_plan"
                })
            ));
            assert!(matches!(
                linux.set_power_plan("performance"),
                Err(PlatformError::Unsupported {
                    platform: "linux",
                    operation: "set_power_plan"
                })
            ));
            assert!(matches!(
                linux.set_process_priority(1234, ProcessPriority::AboveNormal),
                Err(PlatformError::Unsupported {
                    platform: "linux",
                    operation: "set_process_priority"
                })
            ));
            assert!(!linux.is_process_running(1234));
            assert_eq!(linux.process_identity(1234), None);
        }
    }

    #[test]
    fn macos_platform_supports_live_or_cross_target_fallback() {
        let mac = MacOsPlatform::new();
        assert_eq!(mac.name(), "macos");
        assert!(mac.is_supported());
        assert!(mac.supports_tray());

        // Power plan switching requires root (`sudo pmset`) on macOS, so it is explicitly unsupported.
        assert!(matches!(
            mac.active_power_plan(),
            Err(PlatformError::Unsupported {
                platform: "macos",
                operation: "active_power_plan"
            })
        ));
        assert!(matches!(
            mac.set_power_plan("any"),
            Err(PlatformError::Unsupported {
                platform: "macos",
                operation: "set_power_plan"
            })
        ));

        #[cfg(target_os = "macos")]
        {
            assert!(mac.power_source().is_ok());
            assert!(mac.ram_hardware_details().is_ok());
            assert!(mac.system_gpus().is_ok());
            assert!(mac.is_process_running(std::process::id()));
            assert!(mac.process_identity(std::process::id()).is_some());
        }
        #[cfg(not(target_os = "macos"))]
        {
            assert!(matches!(
                mac.power_source(),
                Err(PlatformError::Unsupported {
                    platform: "macos",
                    operation: "power_source"
                })
            ));
            assert!(matches!(
                mac.set_process_priority(1234, ProcessPriority::AboveNormal),
                Err(PlatformError::Unsupported {
                    platform: "macos",
                    operation: "set_process_priority"
                })
            ));
            assert!(!mac.is_process_running(1234));
            assert_eq!(mac.process_identity(1234), None);
        }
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
