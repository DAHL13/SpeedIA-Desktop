use speedia_core::hardware::{RamHardwareDetails, SystemGpuInfo};

use crate::{Platform, PlatformError, PowerPlan, PowerSource, ProcessPriority};

/// Standard Windows "High performance" power scheme GUID.
pub const WINDOWS_HIGH_PERFORMANCE_GUID: &str = "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c";

/// Standard Windows "Ultimate Performance" power scheme GUID.
pub const WINDOWS_ULTIMATE_PERFORMANCE_GUID: &str = "e9a42b02-d5df-448d-aa00-03f14749eb61";

/// Windows platform adapter.
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsPlatform;

impl WindowsPlatform {
    /// Creates a new Windows platform adapter.
    pub fn new() -> Self {
        Self
    }
}

/// Validates a canonical `8-4-4-4-12` hexadecimal Windows power scheme GUID.
pub fn is_valid_power_guid(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (idx, &b) in bytes.iter().enumerate() {
        let is_hyphen = matches!(idx, 8 | 13 | 18 | 23);
        if is_hyphen {
            if b != b'-' {
                return false;
            }
        } else if !b.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

/// Parses a single `powercfg /getactivescheme` or `powercfg /list` line in any OS locale.
pub fn parse_powercfg_line(line: &str) -> Option<PowerPlan> {
    let mut found: Option<(usize, String)> = None;

    for (idx, _) in line.char_indices() {
        let end = idx + 36;
        if end <= line.len() && line.is_char_boundary(end) {
            let candidate = &line[idx..end];
            if is_valid_power_guid(candidate) {
                let prev_ok =
                    idx == 0 || !line[..idx].ends_with(|c: char| c.is_ascii_alphanumeric());
                let next_ok = end == line.len()
                    || !line[end..].starts_with(|c: char| c.is_ascii_alphanumeric());
                if prev_ok && next_ok {
                    found = Some((end, candidate.to_ascii_lowercase()));
                    break;
                }
            }
        }
    }

    let (guid_end, id) = found?;
    let rest = &line[guid_end..];
    let name = match (rest.find('('), rest.rfind(')')) {
        (Some(open), Some(close)) if close > open => {
            let extracted = rest[open + 1..close].trim();
            if extracted.is_empty() {
                id.clone()
            } else {
                extracted.to_owned()
            }
        }
        _ => id.clone(),
    };

    Some(PowerPlan { id, name })
}

/// Parses the active scheme from `powercfg /getactivescheme` output.
pub fn parse_powercfg_active_scheme(output: &str) -> Option<PowerPlan> {
    output.lines().find_map(parse_powercfg_line)
}

/// Parses all listed schemes from `powercfg /list` output.
pub fn parse_powercfg_list(output: &str) -> Vec<PowerPlan> {
    output.lines().filter_map(parse_powercfg_line).collect()
}

/// Selects a high-performance Windows power plan if one exists on the system.
///
/// Never creates or modifies OS power plans when Modern Standby omits them.
pub fn select_high_performance_plan_id(plans: &[PowerPlan]) -> Option<String> {
    if let Some(plan) = plans
        .iter()
        .find(|p| p.id.eq_ignore_ascii_case(WINDOWS_HIGH_PERFORMANCE_GUID))
    {
        return Some(plan.id.clone());
    }

    if let Some(plan) = plans
        .iter()
        .find(|p| p.id.eq_ignore_ascii_case(WINDOWS_ULTIMATE_PERFORMANCE_GUID))
    {
        return Some(plan.id.clone());
    }

    const PATTERNS: &[&str] = &[
        "high performance",
        "alto rendimiento",
        "ultimate performance",
        "máximo rendimiento",
        "maximo rendimiento",
    ];
    plans
        .iter()
        .find(|p| {
            let lower = p.name.to_lowercase();
            PATTERNS.iter().any(|pat| lower.contains(pat))
        })
        .map(|p| p.id.clone())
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
        #[cfg(target_os = "windows")]
        {
            win32_impl::query_active_power_plan()
        }
        #[cfg(not(target_os = "windows"))]
        {
            Err(PlatformError::Unsupported {
                platform: self.name(),
                operation: "active_power_plan",
            })
        }
    }

    fn list_power_plans(&self) -> Result<Vec<PowerPlan>, PlatformError> {
        #[cfg(target_os = "windows")]
        {
            win32_impl::query_list_power_plans()
        }
        #[cfg(not(target_os = "windows"))]
        {
            Err(PlatformError::Unsupported {
                platform: self.name(),
                operation: "list_power_plans",
            })
        }
    }

    fn set_power_plan(&self, plan_id: &str) -> Result<(), PlatformError> {
        #[cfg(target_os = "windows")]
        {
            win32_impl::apply_power_plan(plan_id)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = plan_id;
            Err(PlatformError::Unsupported {
                platform: self.name(),
                operation: "set_power_plan",
            })
        }
    }

    fn high_performance_plan_id(&self) -> Result<Option<String>, PlatformError> {
        #[cfg(target_os = "windows")]
        {
            let plans = self.list_power_plans()?;
            Ok(select_high_performance_plan_id(&plans))
        }
        #[cfg(not(target_os = "windows"))]
        {
            Err(PlatformError::Unsupported {
                platform: self.name(),
                operation: "high_performance_plan_id",
            })
        }
    }

    fn set_process_priority(
        &self,
        pid: u32,
        priority: ProcessPriority,
    ) -> Result<(), PlatformError> {
        #[cfg(target_os = "windows")]
        {
            win32_impl::apply_process_priority(pid, priority)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (pid, priority);
            Err(PlatformError::Unsupported {
                platform: self.name(),
                operation: "set_process_priority",
            })
        }
    }

    fn process_priority(&self, pid: u32) -> Result<ProcessPriority, PlatformError> {
        #[cfg(target_os = "windows")]
        {
            win32_impl::query_process_priority(pid)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = pid;
            Err(PlatformError::Unsupported {
                platform: self.name(),
                operation: "process_priority",
            })
        }
    }

    fn is_process_running(&self, pid: u32) -> bool {
        #[cfg(target_os = "windows")]
        {
            win32_impl::check_process_running(pid)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = pid;
            false
        }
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
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    use serde::Deserialize;
    use speedia_core::hardware::{
        WmiMemoryModule, classify_gpu_kind, interpret_wmi_physical_memory,
    };
    use windows::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, HANDLE, STILL_ACTIVE};
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, DXGI_ADAPTER_DESC1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIAdapter1,
        IDXGIFactory1,
    };
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    use windows::Win32::System::Threading::{
        ABOVE_NORMAL_PRIORITY_CLASS, GetExitCodeProcess, GetPriorityClass, HIGH_PRIORITY_CLASS,
        NORMAL_PRIORITY_CLASS, OpenProcess, PROCESS_CREATION_FLAGS,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_INFORMATION, SetPriorityClass,
    };
    use wmi::WMIConnection;

    use super::*;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    struct OwnedHandle(HANDLE);

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `self.0` was opened via Win32 `OpenProcess` and is closed once on drop.
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    fn run_powercfg(args: &[&str]) -> Result<String, PlatformError> {
        let output = Command::new("powercfg")
            .args(args)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|err| {
                PlatformError::CommandFailed(format!("failed to run powercfg: {err}"))
            })?;

        let stdout = String::from_utf8(output.stdout)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let detail = if stderr.trim().is_empty() {
                stdout.trim()
            } else {
                stderr.trim()
            };
            return Err(PlatformError::CommandFailed(format!(
                "powercfg {} failed ({}): {}",
                args.join(" "),
                output.status,
                detail
            )));
        }

        Ok(stdout)
    }

    pub fn query_active_power_plan() -> Result<PowerPlan, PlatformError> {
        let stdout = run_powercfg(&["/getactivescheme"])?;
        parse_powercfg_active_scheme(&stdout).ok_or_else(|| {
            PlatformError::InvalidState(format!(
                "could not parse active power plan from powercfg output: {}",
                stdout.trim()
            ))
        })
    }

    pub fn query_list_power_plans() -> Result<Vec<PowerPlan>, PlatformError> {
        let stdout = run_powercfg(&["/list"])?;
        Ok(parse_powercfg_list(&stdout))
    }

    pub fn apply_power_plan(plan_id: &str) -> Result<(), PlatformError> {
        if !is_valid_power_guid(plan_id) {
            return Err(PlatformError::InvalidState(format!(
                "invalid Windows power plan GUID '{plan_id}'"
            )));
        }
        let _ = run_powercfg(&["/setactive", plan_id])?;
        Ok(())
    }

    fn priority_to_win32_class(priority: ProcessPriority) -> PROCESS_CREATION_FLAGS {
        match priority {
            ProcessPriority::Normal => NORMAL_PRIORITY_CLASS,
            ProcessPriority::AboveNormal => ABOVE_NORMAL_PRIORITY_CLASS,
            ProcessPriority::High => HIGH_PRIORITY_CLASS,
        }
    }

    pub fn apply_process_priority(
        pid: u32,
        priority: ProcessPriority,
    ) -> Result<(), PlatformError> {
        if pid == 0 {
            return Err(PlatformError::InvalidState(
                "cannot adjust priority of PID 0".to_owned(),
            ));
        }

        // SAFETY: `OpenProcess` returns a valid handle or an error; `OwnedHandle` ensures closure.
        let handle =
            unsafe { OpenProcess(PROCESS_SET_INFORMATION, false, pid) }.map_err(|err| {
                PlatformError::CommandFailed(format!("OpenProcess(PID {pid}) failed: {err}"))
            })?;
        let handle = OwnedHandle(handle);

        let class = priority_to_win32_class(priority);
        // SAFETY: `handle.0` was opened with `PROCESS_SET_INFORMATION` and `class` is a valid non-realtime priority class.
        unsafe { SetPriorityClass(handle.0, class) }.map_err(|err| {
            PlatformError::CommandFailed(format!(
                "SetPriorityClass(PID {pid}, {priority}) failed: {err}"
            ))
        })?;

        Ok(())
    }

    pub fn query_process_priority(pid: u32) -> Result<ProcessPriority, PlatformError> {
        if pid == 0 {
            return Err(PlatformError::InvalidState(
                "cannot query priority of PID 0".to_owned(),
            ));
        }

        // SAFETY: `OpenProcess` returns a valid handle or an error; `OwnedHandle` ensures closure.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
            .map_err(|err| {
                PlatformError::CommandFailed(format!("OpenProcess(PID {pid}) failed: {err}"))
            })?;
        let handle = OwnedHandle(handle);

        // SAFETY: `handle.0` was opened with `PROCESS_QUERY_LIMITED_INFORMATION`.
        let raw_class = unsafe { GetPriorityClass(handle.0) };
        if raw_class == 0 {
            return Err(PlatformError::CommandFailed(format!(
                "GetPriorityClass(PID {pid}) returned 0"
            )));
        }

        if raw_class == HIGH_PRIORITY_CLASS.0 {
            Ok(ProcessPriority::High)
        } else if raw_class == ABOVE_NORMAL_PRIORITY_CLASS.0 {
            Ok(ProcessPriority::AboveNormal)
        } else {
            Ok(ProcessPriority::Normal)
        }
    }

    pub fn check_process_running(pid: u32) -> bool {
        if pid == 0 {
            return false;
        }

        // SAFETY: `OpenProcess` queries process existence and exit status safely.
        match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
            Ok(handle) => {
                let handle = OwnedHandle(handle);
                let mut exit_code = 0_u32;
                // SAFETY: `handle.0` is valid and `exit_code` is stack-allocated.
                unsafe { GetExitCodeProcess(handle.0, &mut exit_code) }.is_ok()
                    && exit_code == STILL_ACTIVE.0 as u32
            }
            Err(err) => err.code() == ERROR_ACCESS_DENIED.to_hresult(),
        }
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_power_guids_strictly() {
        assert!(is_valid_power_guid("381b4222-f694-41f0-9685-ff5bb260df2e"));
        assert!(is_valid_power_guid("8C5E7FDA-E8BF-4A96-9A85-A6E23A8C635C"));
        assert!(!is_valid_power_guid("381b4222-f694-41f0-9685-ff5bb260df2"));
        assert!(!is_valid_power_guid("381b4222-f694-41f0-9685-ff5bb260df2z"));
        assert!(!is_valid_power_guid(
            "381b4222-f694-41f0-9685-ff5bb260df2e && calc"
        ));
    }

    #[test]
    fn parses_english_and_spanish_powercfg_outputs() {
        let spanish_active =
            "GUID de plan de energía: 381b4222-f694-41f0-9685-ff5bb260df2e  (Equilibrado)\r\n";
        assert_eq!(
            parse_powercfg_active_scheme(spanish_active),
            Some(PowerPlan {
                id: "381b4222-f694-41f0-9685-ff5bb260df2e".to_owned(),
                name: "Equilibrado".to_owned(),
            })
        );

        let english_list = "\
Existing Power Schemes (* Active)\n\
-----------------------------------\n\
Power Scheme GUID: 381b4222-f694-41f0-9685-ff5bb260df2e  (Balanced) *\n\
Power Scheme GUID: 8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c  (High performance (OEM))\n\
Power Scheme GUID: a1841308-3541-4fab-bc81-f71556f20b4a  (Power saver)\n";

        let plans = parse_powercfg_list(english_list);
        assert_eq!(plans.len(), 3);
        assert_eq!(plans[0].name, "Balanced");
        assert_eq!(plans[1].name, "High performance (OEM)");
        assert_eq!(
            select_high_performance_plan_id(&plans).as_deref(),
            Some("8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c")
        );
    }

    #[test]
    fn handles_modern_standby_missing_high_performance_and_ultimate_fallback() {
        let modern_standby = "\
Combinaciones de energía existentes (* activas)\n\
------------------------------------------------\n\
GUID de plan de energía: 381b4222-f694-41f0-9685-ff5bb260df2e  (Equilibrado) *\n";
        let single = parse_powercfg_list(modern_standby);
        assert_eq!(single.len(), 1);
        assert_eq!(select_high_performance_plan_id(&single), None);

        let custom_ultimate = vec![
            PowerPlan {
                id: "381b4222-f694-41f0-9685-ff5bb260df2e".to_owned(),
                name: "Equilibrado".to_owned(),
            },
            PowerPlan {
                id: "11111111-2222-3333-4444-555555555555".to_owned(),
                name: "Máximo rendimiento".to_owned(),
            },
        ];
        assert_eq!(
            select_high_performance_plan_id(&custom_ultimate).as_deref(),
            Some("11111111-2222-3333-4444-555555555555")
        );
    }
}
