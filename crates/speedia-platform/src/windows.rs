use speedia_core::hardware::{RamHardwareDetails, SystemGpuInfo};

use crate::{Platform, PlatformError, PowerPlan, PowerSource, ProcessPriority};

/// Windows platform adapter (Stage 1 hardware/power queries implemented; Stage 3 stubs remain).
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
        #[cfg(target_os = "windows")]
        {
            win32_impl::query_power_source()
        }
        #[cfg(not(target_os = "windows"))]
        {
            Err(PlatformError::Unsupported {
                platform: self.name(),
                operation: "power_source",
            })
        }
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

    fn ram_hardware_details(&self) -> Result<RamHardwareDetails, PlatformError> {
        #[cfg(target_os = "windows")]
        {
            win32_impl::query_ram_hardware_details()
        }
        #[cfg(not(target_os = "windows"))]
        {
            Err(PlatformError::Unsupported {
                platform: self.name(),
                operation: "ram_hardware_details",
            })
        }
    }

    fn system_gpus(&self) -> Result<Vec<SystemGpuInfo>, PlatformError> {
        #[cfg(target_os = "windows")]
        {
            win32_impl::query_system_gpus()
        }
        #[cfg(not(target_os = "windows"))]
        {
            Err(PlatformError::Unsupported {
                platform: self.name(),
                operation: "system_gpus",
            })
        }
    }
}

#[cfg(target_os = "windows")]
mod win32_impl {
    use std::collections::HashSet;

    use serde::Deserialize;
    use speedia_core::hardware::{
        WmiMemoryModule, classify_gpu_kind, interpret_wmi_physical_memory,
    };
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, DXGI_ADAPTER_DESC1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIAdapter1,
        IDXGIFactory1,
    };
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    use wmi::WMIConnection;

    use super::*;

    #[derive(Debug, Deserialize)]
    struct Win32PhysicalMemoryRow {
        #[serde(rename = "Capacity")]
        capacity: Option<u64>,
        #[serde(rename = "ConfiguredClockSpeed")]
        configured_clock_speed: Option<u32>,
        #[serde(rename = "Speed")]
        speed: Option<u32>,
        #[serde(rename = "SMBIOSMemoryType")]
        smbios_memory_type: Option<u16>,
        #[serde(rename = "MemoryType")]
        memory_type: Option<u16>,
        #[serde(rename = "DeviceLocator")]
        device_locator: Option<String>,
        #[serde(rename = "BankLabel")]
        bank_label: Option<String>,
    }

    pub fn query_power_source() -> Result<PowerSource, PlatformError> {
        let mut status = SYSTEM_POWER_STATUS::default();
        // SAFETY: `status` is a valid stack-allocated `SYSTEM_POWER_STATUS`.
        unsafe { GetSystemPowerStatus(&mut status) }.map_err(|err| {
            PlatformError::CommandFailed(format!("GetSystemPowerStatus failed: {err}"))
        })?;

        Ok(match status.ACLineStatus {
            1 => PowerSource::Ac,
            0 => PowerSource::Battery,
            _ => PowerSource::Unknown,
        })
    }

    pub fn query_ram_hardware_details() -> Result<RamHardwareDetails, PlatformError> {
        // Run COM/WMI on a fresh thread so apartment threading matches regardless of caller thread.
        let handle = std::thread::spawn(|| -> Result<RamHardwareDetails, PlatformError> {
            let wmi_con = WMIConnection::new().map_err(|err| {
                PlatformError::CommandFailed(format!("WMI connection failed: {err}"))
            })?;
            let rows: Vec<Win32PhysicalMemoryRow> = wmi_con
                .raw_query(
                    "SELECT Capacity, ConfiguredClockSpeed, Speed, SMBIOSMemoryType, MemoryType, DeviceLocator, BankLabel FROM Win32_PhysicalMemory",
                )
                .map_err(|err| {
                    PlatformError::CommandFailed(format!("Win32_PhysicalMemory query failed: {err}"))
                })?;

            let modules: Vec<WmiMemoryModule> = rows
                .into_iter()
                .map(|row| WmiMemoryModule {
                    capacity_bytes: row.capacity,
                    configured_clock_speed: row.configured_clock_speed,
                    speed: row.speed,
                    smbios_memory_type: row.smbios_memory_type,
                    memory_type: row.memory_type,
                    device_locator: row.device_locator,
                    bank_label: row.bank_label,
                })
                .collect();

            Ok(interpret_wmi_physical_memory(&modules))
        });

        handle
            .join()
            .map_err(|_| PlatformError::CommandFailed("WMI worker thread panicked".to_owned()))?
    }

    pub fn query_system_gpus() -> Result<Vec<SystemGpuInfo>, PlatformError> {
        // SAFETY: `CreateDXGIFactory1` returns a valid `IDXGIFactory1` or an error.
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.map_err(|err| {
            PlatformError::CommandFailed(format!("CreateDXGIFactory1 failed: {err}"))
        })?;

        let mut gpus = Vec::new();
        let mut seen = HashSet::new();
        let mut index = 0_u32;

        loop {
            // SAFETY: `index` is incremented sequentially until DXGI_ERROR_NOT_FOUND.
            let adapter: IDXGIAdapter1 = match unsafe { factory.EnumAdapters1(index) } {
                Ok(adapter) => adapter,
                Err(_) => break,
            };
            index += 1;

            // SAFETY: `GetDesc1` populates a valid `DXGI_ADAPTER_DESC1` on the adapter interface.
            let desc: DXGI_ADAPTER_DESC1 = match unsafe { adapter.GetDesc1() } {
                Ok(desc) => desc,
                Err(_) => continue,
            };

            let is_software = (desc.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32)) != 0;
            if is_software {
                continue;
            }

            let name_len = desc
                .Description
                .iter()
                .position(|&ch| ch == 0)
                .unwrap_or(desc.Description.len());
            let name = String::from_utf16_lossy(&desc.Description[..name_len])
                .trim()
                .to_owned();
            if name.is_empty() {
                continue;
            }

            let dedup_key = (desc.VendorId, desc.DeviceId, name.clone());
            if !seen.insert(dedup_key) {
                continue;
            }

            let dedicated_vram_bytes = u64::try_from(desc.DedicatedVideoMemory).ok();
            let shared_memory_bytes = u64::try_from(desc.SharedSystemMemory).ok();
            let kind = classify_gpu_kind(
                &name,
                Some(desc.VendorId),
                dedicated_vram_bytes,
                shared_memory_bytes,
            );

            gpus.push(SystemGpuInfo {
                name,
                vendor: vendor_name_from_id(desc.VendorId),
                vendor_id: Some(desc.VendorId),
                device_id: Some(desc.DeviceId),
                kind,
                dedicated_vram_bytes,
                shared_memory_bytes,
            });
        }

        Ok(gpus)
    }

    fn vendor_name_from_id(vendor_id: u32) -> Option<String> {
        match vendor_id {
            0x10DE => Some("NVIDIA".to_owned()),
            0x1002 => Some("AMD".to_owned()),
            0x8086 => Some("Intel".to_owned()),
            0x5143 => Some("Qualcomm".to_owned()),
            0x1414 => Some("Microsoft".to_owned()),
            _ => None,
        }
    }
}
