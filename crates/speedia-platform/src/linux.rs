//! Linux platform adapter (`sysfs`, `powerprofilesctl`, `/proc`, POSIX `setpriority`,
//! DRM GPU discovery, and non-root hardware telemetry).

use std::collections::HashSet;

use speedia_core::hardware::{Detected, RamHardwareDetails, SystemGpuInfo, classify_gpu_kind};
use speedia_core::restore::is_valid_linux_power_profile;
use speedia_core::telemetry::{HardwareTelemetrySample, TelemetryUnavailableCode};

use crate::{Platform, PlatformError, PowerPlan, PowerSource, ProcessIdentity, ProcessPriority};

/// Linux platform adapter.
#[derive(Debug, Default, Clone, Copy)]
pub struct LinuxPlatform;

impl LinuxPlatform {
    /// Creates a new Linux platform adapter.
    pub fn new() -> Self {
        Self
    }
}

/// Raw entry read from `/sys/class/power_supply/<device>/`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SysfsPowerSupplyEntry {
    pub supply_type: String,
    pub online: Option<u8>,
    pub status: Option<String>,
}

/// Detailed profile entry parsed from `powerprofilesctl list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxPowerProfileEntry {
    pub plan: PowerPlan,
    pub active: bool,
    pub degraded: bool,
}

/// Raw entry read from `/sys/class/drm/card<N>/device/`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinuxDrmCardEntry {
    pub card_name: String,
    pub vendor_hex: Option<String>,
    pub device_hex: Option<String>,
    pub vram_total_bytes: Option<u64>,
    pub uevent: Option<String>,
}

/// Non-root Linux GPU telemetry readings gathered from NVML or AMD DRM sysfs.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LinuxGpuTelemetryReading {
    pub gpu_name: Option<String>,
    pub gpu_utilization_percent: Option<f32>,
    pub gpu_vram_used_bytes: Option<u64>,
    pub gpu_vram_total_bytes: Option<u64>,
    pub gpu_temperature_celsius: Option<f32>,
    pub gpu_source: Option<String>,
    pub gpu_temp_source: Option<String>,
}

/// Formats a friendly English display name for a validated Linux power profile ID.
pub fn linux_power_profile_display_name(profile_id: &str) -> &'static str {
    match profile_id {
        "power-saver" => "Power Saver",
        "balanced" => "Balanced",
        "performance" => "Performance",
        _ => "Unknown",
    }
}

/// Parses `powerprofilesctl get` output into a validated [`PowerPlan`].
pub fn parse_powerprofilesctl_get(output: &str) -> Option<PowerPlan> {
    let trimmed = output.trim();
    if is_valid_linux_power_profile(trimmed) {
        Some(PowerPlan {
            id: trimmed.to_owned(),
            name: linux_power_profile_display_name(trimmed).to_owned(),
            degraded: false,
        })
    } else {
        None
    }
}

/// Parses `powerprofilesctl list` output including active and degraded state.
pub fn parse_powerprofilesctl_list_detailed(output: &str) -> Vec<LinuxPowerProfileEntry> {
    let mut entries: Vec<LinuxPowerProfileEntry> = Vec::new();
    let mut current: Option<LinuxPowerProfileEntry> = None;

    for raw_line in output.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let (is_active_marker, candidate) = if let Some(rest) = trimmed.strip_prefix('*') {
            (true, rest.trim())
        } else {
            (false, trimmed)
        };

        if let Some(profile_name) = candidate.strip_suffix(':')
            && is_valid_linux_power_profile(profile_name)
        {
            if let Some(prev) = current.take() {
                entries.push(prev);
            }
            current = Some(LinuxPowerProfileEntry {
                plan: PowerPlan {
                    id: profile_name.to_owned(),
                    name: linux_power_profile_display_name(profile_name).to_owned(),
                    degraded: false,
                },
                active: is_active_marker,
                degraded: false,
            });
            continue;
        }

        if let Some(entry) = current.as_mut()
            && let Some(rest) = trimmed.strip_prefix("Degraded:")
        {
            let value = rest.trim().to_ascii_lowercase();
            if !value.is_empty() && !matches!(value.as_str(), "no" | "false" | "none") {
                entry.degraded = true;
                entry.plan.degraded = true;
            }
        }
    }

    if let Some(last) = current {
        entries.push(last);
    }
    entries
}

/// Parses available Linux power plans from `powerprofilesctl list` output.
pub fn parse_powerprofilesctl_list(output: &str) -> Vec<PowerPlan> {
    parse_powerprofilesctl_list_detailed(output)
        .into_iter()
        .map(|entry| entry.plan)
        .collect()
}

/// Selects `"performance"` from a pre-fetched slice of Linux power plans only when not degraded (H5-08).
pub fn select_linux_high_performance_plan_id(plans: &[PowerPlan]) -> Option<String> {
    plans
        .iter()
        .find(|p| p.id == "performance" && !p.degraded)
        .map(|p| p.id.clone())
}

/// Selects `"performance"` from detailed `powerprofilesctl list` entries only when not degraded.
pub fn select_non_degraded_linux_performance_id(
    entries: &[LinuxPowerProfileEntry],
) -> Option<String> {
    entries
        .iter()
        .find(|e| e.plan.id == "performance" && !e.degraded)
        .map(|e| e.plan.id.clone())
}

/// Determines [`PowerSource`] from `/sys/class/power_supply/*` entries.
pub fn parse_sysfs_power_supplies(entries: &[SysfsPowerSupplyEntry]) -> PowerSource {
    let mut mains_online = false;
    let mut mains_offline = false;
    let mut battery_discharging = false;
    let mut battery_ac_connected = false;

    for entry in entries {
        let kind = entry.supply_type.trim().to_ascii_lowercase();
        match kind.as_str() {
            "mains" | "usb" | "usb_pd" | "usb_c" => match entry.online {
                Some(1) => mains_online = true,
                Some(0) => mains_offline = true,
                _ => {}
            },
            "battery" => {
                if let Some(status) = entry.status.as_deref() {
                    match status.trim().to_ascii_lowercase().as_str() {
                        "discharging" => battery_discharging = true,
                        "charging" | "full" | "not charging" => battery_ac_connected = true,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    if mains_online {
        PowerSource::Ac
    } else if battery_discharging || (mains_offline && !battery_ac_connected) {
        PowerSource::Battery
    } else if battery_ac_connected {
        PowerSource::Ac
    } else {
        PowerSource::Unknown
    }
}

/// Returns `true` only when `kill(pid, 0)` succeeded (`rc == 0`).
///
/// `EPERM` (and all other non-zero failures) means the process does not belong to our user (or
/// does not exist), matching Windows' `ERROR_ACCESS_DENIED => false` semantics (H-07 / H5-09).
pub fn unix_kill_zero_indicates_owned_process(rc: i32, _errno: i32) -> bool {
    rc == 0
}

/// Returns whether Linux `RLIMIT_NICE` (or `root` UID) allows raising process priority to `priority`.
///
/// Linux maps `nice` values via `rlim_cur >= 20 - nice`, so `-5` (`AboveNormal`) needs `>= 25`
/// and `-10` (`High`) needs `>= 30`.
pub fn linux_rlimit_allows_priority(
    rlim_cur: u64,
    is_root: bool,
    priority: ProcessPriority,
) -> bool {
    match priority {
        ProcessPriority::Normal => true,
        _ if is_root => true,
        ProcessPriority::AboveNormal => rlim_cur >= 25,
        ProcessPriority::High => rlim_cur >= 30,
    }
}

/// Maps SpeedIA's non-realtime [`ProcessPriority`] levels to POSIX `nice` values.
pub fn priority_to_unix_nice(priority: ProcessPriority) -> i32 {
    match priority {
        ProcessPriority::Normal => 0,
        ProcessPriority::AboveNormal => -5,
        ProcessPriority::High => -10,
    }
}

/// Maps a POSIX `nice` value back to SpeedIA's managed [`ProcessPriority`] levels.
///
/// Rejects values outside `-10..=0` so unmanaged lower or extreme priorities are never clobbered.
pub fn unix_nice_to_priority(nice: i32) -> Result<ProcessPriority, PlatformError> {
    match nice {
        0 => Ok(ProcessPriority::Normal),
        -5..=-1 => Ok(ProcessPriority::AboveNormal),
        -10..=-6 => Ok(ProcessPriority::High),
        n if n > 0 => Err(PlatformError::InvalidState(format!(
            "process has positive nice value {n} (below SpeedIA's managed priority levels)"
        ))),
        n => Err(PlatformError::InvalidState(format!(
            "process has extreme nice value {n} (outside SpeedIA's managed priority levels)"
        ))),
    }
}

/// Parses Linux `/proc/<pid>/stat` to extract `(state_char, starttime_ticks)`.
///
/// Uses the last `')'` delimiter so executable `comm` names containing spaces or parentheses
/// cannot misalign field indices. Returns `None` for zombies (`'Z'`) or dead processes (`'X'`).
pub fn parse_proc_stat_identity(stat_content: &str) -> Option<(char, u64)> {
    let close_paren = stat_content.rfind(')')?;
    let after = stat_content.get(close_paren + 1..)?.trim_start();
    let mut fields = after.split_whitespace();
    let state = fields.next()?.chars().next()?;
    if matches!(state, 'Z' | 'X' | 'x') {
        return None;
    }
    // Field 3 is `state` (index 0 in `after`); field 22 is `starttime` (index 19 in `after`).
    // After consuming index 0 (`state`), advance 18 items to reach index 19.
    let starttime_str = fields.nth(18)?;
    let starttime = starttime_str.parse::<u64>().ok()?;
    Some((state, starttime))
}

fn parse_hex_u32(raw: Option<&str>) -> Option<u32> {
    let trimmed = raw?.trim();
    let hex = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    u32::from_str_radix(hex, 16).ok()
}

fn vendor_name_from_pci_id(vendor_id: u32) -> Option<String> {
    match vendor_id {
        0x10DE => Some("NVIDIA".to_owned()),
        0x1002 => Some("AMD".to_owned()),
        0x8086 => Some("Intel".to_owned()),
        0x5143 => Some("Qualcomm".to_owned()),
        0x1414 => Some("Microsoft".to_owned()),
        _ => None,
    }
}

fn parse_uevent_field<'a>(uevent: &'a str, key: &str) -> Option<&'a str> {
    for line in uevent.lines() {
        if let Some((k, v)) = line.split_once('=')
            && k.trim() == key
        {
            let val = v.trim();
            if !val.is_empty() {
                return Some(val);
            }
        }
    }
    None
}

/// Builds normalized [`SystemGpuInfo`] entries from Linux `/sys/class/drm/card*` metadata.
pub fn parse_linux_drm_gpu_sysfs(entries: &[LinuxDrmCardEntry]) -> Vec<SystemGpuInfo> {
    let mut gpus = Vec::new();
    let mut seen_slots = HashSet::new();

    for entry in entries {
        let vendor_id = parse_hex_u32(entry.vendor_hex.as_deref());
        let device_id = parse_hex_u32(entry.device_hex.as_deref());
        let Some(vid) = vendor_id else {
            continue;
        };

        let pci_slot = entry
            .uevent
            .as_deref()
            .and_then(|u| parse_uevent_field(u, "PCI_SLOT_NAME"))
            .map(str::to_owned);
        let dedup_key = pci_slot.unwrap_or_else(|| entry.card_name.clone());
        if !seen_slots.insert(dedup_key) {
            continue;
        }

        let driver = entry
            .uevent
            .as_deref()
            .and_then(|u| parse_uevent_field(u, "DRIVER"));
        let vendor = vendor_name_from_pci_id(vid);
        let name = match (vendor.as_deref(), device_id, driver) {
            (Some(v), Some(did), Some(drv)) => format!("{v} GPU [{did:04x}] ({drv})"),
            (Some(v), Some(did), None) => format!("{v} GPU [{did:04x}]"),
            (Some(v), None, Some(drv)) => format!("{v} GPU ({drv})"),
            (Some(v), None, None) => format!("{v} GPU"),
            (None, Some(did), _) => format!("PCI GPU [{vid:04x}:{did:04x}]"),
            (None, None, _) => format!("DRM GPU ({})", entry.card_name),
        };

        let kind = classify_gpu_kind(&name, Some(vid), entry.vram_total_bytes, None);
        gpus.push(SystemGpuInfo {
            name,
            vendor,
            vendor_id: Some(vid),
            device_id,
            kind,
            dedicated_vram_bytes: entry.vram_total_bytes,
            shared_memory_bytes: None,
        });
    }

    gpus
}

/// Enriches Linux NVIDIA DRM entries lacking sysfs `mem_info_vram_total` using NVML data (H5-10).
pub fn enrich_linux_gpus_with_nvml(
    gpus: &mut [SystemGpuInfo],
    nvml: Option<&LinuxGpuTelemetryReading>,
) {
    let Some(nvml) = nvml else {
        return;
    };
    let nvml_total = nvml.gpu_vram_total_bytes.filter(|&v| v > 0);
    let nvml_name = nvml
        .gpu_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if nvml_total.is_none() && nvml_name.is_none() {
        return;
    }

    for gpu in gpus {
        if gpu.vendor_id == Some(0x10DE) && gpu.dedicated_vram_bytes.is_none() {
            if let Some(total) = nvml_total {
                gpu.dedicated_vram_bytes = Some(total);
            }
            if let Some(name) = nvml_name {
                gpu.name = name.to_owned();
            }
            gpu.kind = classify_gpu_kind(
                &gpu.name,
                gpu.vendor_id,
                gpu.dedicated_vram_bytes,
                gpu.shared_memory_bytes,
            );
            break;
        }
    }
}

/// Parses a Linux sysfs millidegree Celsius temperature string (e.g. `"52300"` -> `52.3 °C`).
///
/// Accepts readings in `5.0..=115.0 °C` (allowing hot laptop dies under inference load)
/// and rejects implausible sensor readings outside that range (H5-13).
pub fn parse_linux_thermal_millidegrees(raw: &str) -> Option<f32> {
    let millis = raw.trim().parse::<i64>().ok()?;
    if millis <= 0 {
        return None;
    }
    let celsius = (millis as f64) / 1000.0;
    if (5.0..=115.0).contains(&celsius) {
        Some(((celsius * 10.0).round() / 10.0) as f32)
    } else {
        None
    }
}

/// Validates a raw integer temperature returned by `nvmlDeviceGetTemperature` (H5-13).
///
/// Rejects `0` and implausible readings outside `1..=130 °C`.
pub fn sanitize_nvml_temperature_celsius(raw_c: u32) -> Option<f32> {
    if (1..=130).contains(&raw_c) {
        Some(raw_c as f32)
    } else {
        None
    }
}

/// Assembles a Linux [`HardwareTelemetrySample`] from non-root GPU and thermal zone readings.
pub fn build_linux_hardware_telemetry(
    gpu: Option<LinuxGpuTelemetryReading>,
    system_temp_c: Option<f32>,
) -> HardwareTelemetrySample {
    let (system_temperature_celsius, system_temperature_unavailable_code, sys_temp_source) =
        match system_temp_c {
            Some(c) => (
                Detected::known(c),
                None,
                Some("linux_thermal_zone".to_owned()),
            ),
            None => (
                Detected::unknown(
                    "Linux thermal zone temperature sensor not readable without elevated permissions.",
                ),
                Some(TelemetryUnavailableCode::SystemTemperatureUnavailable),
                None,
            ),
        };

    let Some(gpu) = gpu else {
        return HardwareTelemetrySample {
            gpu_name: None,
            gpu_utilization_percent: Detected::unknown(
                "GPU utilization sensor is not exposed by current Linux driver.",
            ),
            gpu_utilization_unavailable_code: Some(
                TelemetryUnavailableCode::GpuTelemetryUnavailable,
            ),
            gpu_vram_used_bytes: Detected::unknown(
                "GPU VRAM usage sensor is not exposed by current Linux driver.",
            ),
            gpu_vram_total_bytes: Detected::unknown(
                "GPU total VRAM sensor is not exposed by current Linux driver.",
            ),
            gpu_vram_unavailable_code: Some(TelemetryUnavailableCode::GpuTelemetryUnavailable),
            gpu_temperature_celsius: Detected::unknown(
                "GPU temperature sensor is not exposed by current Linux driver.",
            ),
            gpu_temperature_unavailable_code: Some(
                TelemetryUnavailableCode::GpuTemperatureUnavailable,
            ),
            system_temperature_celsius,
            system_temperature_unavailable_code,
            gpu_source: None,
            temperature_source: sys_temp_source,
        };
    };

    let (gpu_utilization_percent, gpu_utilization_unavailable_code) =
        match gpu.gpu_utilization_percent {
            Some(u) => (Detected::known(u.clamp(0.0, 100.0)), None),
            None => (
                Detected::unknown("GPU utilization sensor is not exposed on this Linux adapter."),
                Some(TelemetryUnavailableCode::GpuTelemetryUnavailable),
            ),
        };

    let (gpu_vram_used_bytes, gpu_vram_total_bytes, gpu_vram_unavailable_code) =
        match (gpu.gpu_vram_used_bytes, gpu.gpu_vram_total_bytes) {
            (Some(used), Some(total)) => (Detected::known(used), Detected::known(total), None),
            (Some(used), None) => (
                Detected::known(used),
                Detected::unknown("Total VRAM was not reported by Linux GPU driver."),
                None,
            ),
            (None, Some(total)) => (
                Detected::unknown("Used VRAM was not reported by Linux GPU driver."),
                Detected::known(total),
                Some(TelemetryUnavailableCode::GpuTelemetryUnavailable),
            ),
            (None, None) => (
                Detected::unknown("GPU VRAM usage sensor is not exposed on this Linux adapter."),
                Detected::unknown("GPU total VRAM sensor is not exposed on this Linux adapter."),
                Some(TelemetryUnavailableCode::GpuTelemetryUnavailable),
            ),
        };

    let (gpu_temperature_celsius, gpu_temperature_unavailable_code, temperature_source) =
        match gpu.gpu_temperature_celsius {
            Some(c) => (
                Detected::known(c),
                None,
                gpu.gpu_temp_source.or(sys_temp_source),
            ),
            None => (
                Detected::unknown("GPU temperature sensor is not exposed on this Linux adapter."),
                Some(TelemetryUnavailableCode::GpuTemperatureUnavailable),
                sys_temp_source,
            ),
        };

    HardwareTelemetrySample {
        gpu_name: gpu.gpu_name,
        gpu_utilization_percent,
        gpu_utilization_unavailable_code,
        gpu_vram_used_bytes,
        gpu_vram_total_bytes,
        gpu_vram_unavailable_code,
        gpu_temperature_celsius,
        gpu_temperature_unavailable_code,
        system_temperature_celsius,
        system_temperature_unavailable_code,
        gpu_source: gpu.gpu_source,
        temperature_source,
    }
}

impl Platform for LinuxPlatform {
    fn name(&self) -> &'static str {
        "linux"
    }

    fn is_supported(&self) -> bool {
        true
    }

    fn supports_tray(&self) -> bool {
        true
    }

    fn power_source(&self) -> Result<PowerSource, PlatformError> {
        #[cfg(target_os = "linux")]
        {
            Ok(linux_impl::query_power_source())
        }
        #[cfg(not(target_os = "linux"))]
        {
            Err(PlatformError::Unsupported {
                platform: self.name(),
                operation: "power_source",
            })
        }
    }

    fn active_power_plan(&self) -> Result<PowerPlan, PlatformError> {
        #[cfg(target_os = "linux")]
        {
            linux_impl::query_active_power_plan()
        }
        #[cfg(not(target_os = "linux"))]
        {
            Err(PlatformError::Unsupported {
                platform: self.name(),
                operation: "active_power_plan",
            })
        }
    }

    fn list_power_plans(&self) -> Result<Vec<PowerPlan>, PlatformError> {
        #[cfg(target_os = "linux")]
        {
            linux_impl::query_list_power_plans()
        }
        #[cfg(not(target_os = "linux"))]
        {
            Err(PlatformError::Unsupported {
                platform: self.name(),
                operation: "list_power_plans",
            })
        }
    }

    fn set_power_plan(&self, plan_id: &str) -> Result<(), PlatformError> {
        #[cfg(target_os = "linux")]
        {
            linux_impl::apply_power_plan(plan_id)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = plan_id;
            Err(PlatformError::Unsupported {
                platform: self.name(),
                operation: "set_power_plan",
            })
        }
    }

    fn high_performance_plan_id(&self) -> Result<Option<String>, PlatformError> {
        #[cfg(target_os = "linux")]
        {
            linux_impl::query_high_performance_plan_id()
        }
        #[cfg(not(target_os = "linux"))]
        {
            Err(PlatformError::Unsupported {
                platform: self.name(),
                operation: "high_performance_plan_id",
            })
        }
    }

    fn select_high_performance_from_plans(&self, plans: &[PowerPlan]) -> Option<String> {
        select_linux_high_performance_plan_id(plans)
    }

    fn can_elevate_process_priority(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            linux_impl::can_elevate_priority()
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }

    fn set_process_priority(
        &self,
        pid: u32,
        priority: ProcessPriority,
    ) -> Result<(), PlatformError> {
        #[cfg(target_os = "linux")]
        {
            linux_impl::apply_process_priority(pid, priority)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (pid, priority);
            Err(PlatformError::Unsupported {
                platform: self.name(),
                operation: "set_process_priority",
            })
        }
    }

    fn process_priority(&self, pid: u32) -> Result<ProcessPriority, PlatformError> {
        #[cfg(target_os = "linux")]
        {
            linux_impl::query_process_priority(pid)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = pid;
            Err(PlatformError::Unsupported {
                platform: self.name(),
                operation: "process_priority",
            })
        }
    }

    fn is_process_running(&self, pid: u32) -> bool {
        #[cfg(target_os = "linux")]
        {
            linux_impl::check_process_running(pid)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = pid;
            false
        }
    }

    fn process_identity(&self, pid: u32) -> Option<ProcessIdentity> {
        #[cfg(target_os = "linux")]
        {
            linux_impl::query_process_identity(pid)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = pid;
            None
        }
    }

    fn ram_hardware_details(&self) -> Result<RamHardwareDetails, PlatformError> {
        #[cfg(target_os = "linux")]
        {
            // Reading SMBIOS DIMM tables (dmidecode) requires root on Linux; SpeedIA never invokes
            // sudo, so we cleanly report unknown hardware DIMM metadata while sysinfo provides RAM size.
            Ok(RamHardwareDetails::default())
        }
        #[cfg(not(target_os = "linux"))]
        {
            Err(PlatformError::Unsupported {
                platform: self.name(),
                operation: "ram_hardware_details",
            })
        }
    }

    fn system_gpus(&self) -> Result<Vec<SystemGpuInfo>, PlatformError> {
        #[cfg(target_os = "linux")]
        {
            Ok(linux_impl::query_system_gpus())
        }
        #[cfg(not(target_os = "linux"))]
        {
            Err(PlatformError::Unsupported {
                platform: self.name(),
                operation: "system_gpus",
            })
        }
    }

    fn hardware_telemetry(&self) -> HardwareTelemetrySample {
        #[cfg(target_os = "linux")]
        {
            linux_impl::query_hardware_telemetry()
        }
        #[cfg(not(target_os = "linux"))]
        {
            HardwareTelemetrySample::all_unavailable(
                "Linux telemetry sensors are only available on Linux hosts.",
                TelemetryUnavailableCode::PlatformUnsupported,
            )
        }
    }
}

#[cfg(target_os = "linux")]
mod linux_impl {
    use std::ffi::{CStr, c_char, c_void};
    use std::fs;
    use std::io::Read;
    use std::path::{Path, PathBuf};
    use std::process::{Command, ExitStatus, Stdio};
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};

    use super::*;

    const CMD_TIMEOUT: Duration = Duration::from_secs(5);
    const MAX_CMD_OUTPUT_BYTES: usize = 256 * 1024;
    const MAX_SYSFS_READ_BYTES: usize = 8 * 1024;
    const MAX_SYSFS_ENTRIES: usize = 64;
    const PIPE_JOIN_TIMEOUT: Duration = Duration::from_millis(250);
    const GROUP_KILL_GRACE: Duration = Duration::from_millis(100);

    fn read_small_text(path: &Path) -> Option<String> {
        let mut file = fs::File::open(path).ok()?;
        let mut buf = Vec::new();
        file.by_ref()
            .take(MAX_SYSFS_READ_BYTES as u64)
            .read_to_end(&mut buf)
            .ok()?;
        Some(String::from_utf8_lossy(&buf).into_owned())
    }

    fn run_command_with_timeout(
        program: &Path,
        args: &[&str],
        envs: &[(&str, &str)],
        timeout: Duration,
    ) -> Result<(ExitStatus, String, String), PlatformError> {
        let mut cmd = Command::new(program);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (k, v) in envs {
            cmd.env(k, v);
        }
        crate::unix_proc::configure_isolated_group(&mut cmd);

        let mut child = cmd.spawn().map_err(|err| {
            PlatformError::CommandFailed(format!("failed to spawn '{}': {err}", program.display()))
        })?;

        let stdout_rx = crate::spawn_bounded_pipe_reader(child.stdout.take(), MAX_CMD_OUTPUT_BYTES);
        let stderr_rx = crate::spawn_bounded_pipe_reader(child.stderr.take(), MAX_CMD_OUTPUT_BYTES);

        let start = Instant::now();
        let status = loop {
            match crate::unix_proc::poll_exit_and_cleanup_group(&mut child, GROUP_KILL_GRACE) {
                Ok(Some(status)) => break status,
                Ok(None) => {
                    if start.elapsed() >= timeout {
                        crate::unix_proc::terminate_and_reap(&mut child, GROUP_KILL_GRACE);
                        let _ = crate::recv_pipe_bytes_with_timeout(&stdout_rx, PIPE_JOIN_TIMEOUT);
                        let _ = crate::recv_pipe_bytes_with_timeout(&stderr_rx, PIPE_JOIN_TIMEOUT);
                        return Err(PlatformError::CommandFailed(format!(
                            "'{}' {} timed out after {} ms",
                            program.display(),
                            args.join(" "),
                            timeout.as_millis()
                        )));
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(err) => {
                    crate::unix_proc::terminate_and_reap(&mut child, GROUP_KILL_GRACE);
                    let _ = crate::recv_pipe_bytes_with_timeout(&stdout_rx, PIPE_JOIN_TIMEOUT);
                    let _ = crate::recv_pipe_bytes_with_timeout(&stderr_rx, PIPE_JOIN_TIMEOUT);
                    return Err(PlatformError::CommandFailed(format!(
                        "failed waiting for '{}': {err}",
                        program.display()
                    )));
                }
            }
        };

        let stdout_bytes = crate::recv_pipe_bytes_with_timeout(&stdout_rx, PIPE_JOIN_TIMEOUT);
        let stderr_bytes = crate::recv_pipe_bytes_with_timeout(&stderr_rx, PIPE_JOIN_TIMEOUT);
        Ok((
            status,
            String::from_utf8_lossy(&stdout_bytes).into_owned(),
            String::from_utf8_lossy(&stderr_bytes).into_owned(),
        ))
    }

    fn resolve_powerprofilesctl_path() -> Option<PathBuf> {
        for candidate in [
            "/usr/bin/powerprofilesctl",
            "/bin/powerprofilesctl",
            "/usr/local/bin/powerprofilesctl",
        ] {
            let path = PathBuf::from(candidate);
            if path.is_file() {
                return Some(path);
            }
        }
        None
    }

    fn run_powerprofilesctl(
        args: &[&str],
        operation: &'static str,
    ) -> Result<String, PlatformError> {
        let Some(binary) = resolve_powerprofilesctl_path() else {
            return Err(PlatformError::Unsupported {
                platform: "linux",
                operation,
            });
        };
        let (status, stdout, stderr) =
            run_command_with_timeout(&binary, args, &[("LC_ALL", "C")], CMD_TIMEOUT)?;
        if !status.success() {
            let detail = if stderr.trim().is_empty() {
                stdout.trim()
            } else {
                stderr.trim()
            };
            let lower = detail.to_ascii_lowercase();
            if lower.contains("serviceunknown")
                || lower.contains("not provided by any .service")
                || lower.contains("failed to activate service")
                || lower.contains("no such file or directory")
            {
                return Err(PlatformError::Unsupported {
                    platform: "linux",
                    operation,
                });
            }
            return Err(PlatformError::CommandFailed(format!(
                "powerprofilesctl {} failed ({}): {}",
                args.join(" "),
                status,
                detail
            )));
        }
        Ok(stdout)
    }

    pub fn query_power_source() -> PowerSource {
        let dir = Path::new("/sys/class/power_supply");
        let Ok(read_dir) = fs::read_dir(dir) else {
            return PowerSource::Unknown;
        };

        let mut entries = Vec::new();
        for item in read_dir.take(MAX_SYSFS_ENTRIES).flatten() {
            let path = item.path();
            let Some(supply_type) = read_small_text(&path.join("type")) else {
                continue;
            };
            let online =
                read_small_text(&path.join("online")).and_then(|s| s.trim().parse::<u8>().ok());
            let status = read_small_text(&path.join("status")).map(|s| s.trim().to_owned());
            entries.push(SysfsPowerSupplyEntry {
                supply_type: supply_type.trim().to_owned(),
                online,
                status,
            });
        }

        parse_sysfs_power_supplies(&entries)
    }

    pub fn query_active_power_plan() -> Result<PowerPlan, PlatformError> {
        let stdout = run_powerprofilesctl(&["get"], "active_power_plan")?;
        parse_powerprofilesctl_get(&stdout).ok_or_else(|| {
            PlatformError::InvalidState(format!(
                "unrecognized powerprofilesctl active profile: {}",
                stdout.trim()
            ))
        })
    }

    pub fn query_list_power_plans() -> Result<Vec<PowerPlan>, PlatformError> {
        let stdout = run_powerprofilesctl(&["list"], "list_power_plans")?;
        Ok(parse_powerprofilesctl_list(&stdout))
    }

    pub fn query_high_performance_plan_id() -> Result<Option<String>, PlatformError> {
        let stdout = run_powerprofilesctl(&["list"], "high_performance_plan_id")?;
        let detailed = parse_powerprofilesctl_list_detailed(&stdout);
        Ok(select_non_degraded_linux_performance_id(&detailed))
    }

    pub fn apply_power_plan(plan_id: &str) -> Result<(), PlatformError> {
        if !is_valid_linux_power_profile(plan_id) {
            return Err(PlatformError::InvalidState(format!(
                "invalid Linux power profile '{plan_id}'"
            )));
        }
        let _ = run_powerprofilesctl(&["set", plan_id], "set_power_plan")?;
        Ok(())
    }

    pub fn can_elevate_priority() -> bool {
        // SAFETY: `geteuid` takes no arguments and cannot fail.
        let is_root = unsafe { libc::geteuid() == 0 };
        if is_root {
            return true;
        }
        let mut rlim = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: `rlim` is a valid mutable pointer to `libc::rlimit`.
        if unsafe { libc::getrlimit(libc::RLIMIT_NICE, &mut rlim) } != 0 {
            return false;
        }
        linux_rlimit_allows_priority(rlim.rlim_cur as u64, false, ProcessPriority::AboveNormal)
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
        let nice = priority_to_unix_nice(priority);
        // SAFETY: `setpriority(PRIO_PROCESS, pid, nice)` is a standard POSIX syscall taking scalar args.
        let rc = unsafe { libc::setpriority(libc::PRIO_PROCESS, pid as libc::id_t, nice) };
        if rc != 0 {
            let err = std::io::Error::last_os_error();
            let raw = err.raw_os_error().unwrap_or(0);
            if nice < 0 && (raw == libc::EACCES || raw == libc::EPERM) {
                return Err(PlatformError::Unsupported {
                    platform: "linux",
                    operation: "set_process_priority",
                });
            }
            return Err(PlatformError::CommandFailed(format!(
                "setpriority(PID {pid}, nice {nice}) failed: {err}"
            )));
        }
        Ok(())
    }

    pub fn query_process_priority(pid: u32) -> Result<ProcessPriority, PlatformError> {
        if pid == 0 {
            return Err(PlatformError::InvalidState(
                "cannot query priority of PID 0".to_owned(),
            ));
        }
        // Clear errno before calling `getpriority` because `-1` is a valid return value.
        // SAFETY: `__errno_location()` returns the thread-local `errno` pointer on Linux.
        unsafe {
            *libc::__errno_location() = 0;
        }
        // SAFETY: `getpriority(PRIO_PROCESS, pid)` is a standard POSIX syscall taking scalar args.
        let nice = unsafe { libc::getpriority(libc::PRIO_PROCESS, pid as libc::id_t) };
        // SAFETY: Reading thread-local `errno` immediately after `getpriority`.
        let errno_val = unsafe { *libc::__errno_location() };
        if nice == -1 && errno_val != 0 {
            let err = std::io::Error::from_raw_os_error(errno_val);
            return Err(PlatformError::CommandFailed(format!(
                "getpriority(PID {pid}) failed: {err}"
            )));
        }
        unix_nice_to_priority(nice)
    }

    pub fn check_process_running(pid: u32) -> bool {
        if pid == 0 {
            return false;
        }
        let Ok(raw_pid) = libc::pid_t::try_from(pid) else {
            return false;
        };
        // SAFETY: `kill(pid, 0)` performs existence/permission checks without sending a signal.
        let rc = unsafe { libc::kill(raw_pid, 0) };
        let errno_val = if rc == 0 {
            0
        } else {
            std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
        };
        if !unix_kill_zero_indicates_owned_process(rc, errno_val) {
            return false;
        }
        // Exclude zombie/dead processes if `/proc/<pid>/stat` is readable.
        let stat_path = PathBuf::from(format!("/proc/{pid}/stat"));
        if let Some(content) = read_small_text(&stat_path) {
            return parse_proc_stat_identity(&content).is_some();
        }
        true
    }

    pub fn query_process_identity(pid: u32) -> Option<ProcessIdentity> {
        if pid == 0 {
            return None;
        }
        let stat_path = PathBuf::from(format!("/proc/{pid}/stat"));
        let content = read_small_text(&stat_path)?;
        let (_state, starttime_ticks) = parse_proc_stat_identity(&content)?;
        let image_name = fs::read_link(format!("/proc/{pid}/exe"))
            .ok()
            .map(|p| p.to_string_lossy().into_owned())
            .filter(|s| !s.trim().is_empty());
        Some(ProcessIdentity {
            pid,
            created_at_100ns: starttime_ticks,
            image_name,
        })
    }

    fn is_drm_card_name(name: &str) -> bool {
        let Some(rest) = name.strip_prefix("card") else {
            return false;
        };
        !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())
    }

    pub fn query_system_gpus() -> Vec<SystemGpuInfo> {
        let dir = Path::new("/sys/class/drm");
        let Ok(read_dir) = fs::read_dir(dir) else {
            return Vec::new();
        };

        let mut raw_entries = Vec::new();
        for item in read_dir.take(MAX_SYSFS_ENTRIES).flatten() {
            let name = item.file_name().to_string_lossy().into_owned();
            if !is_drm_card_name(&name) {
                continue;
            }
            let dev_dir = item.path().join("device");
            if !dev_dir.is_dir() {
                continue;
            }
            let vendor_hex = read_small_text(&dev_dir.join("vendor"));
            let device_hex = read_small_text(&dev_dir.join("device"));
            let vram_total_bytes = read_small_text(&dev_dir.join("mem_info_vram_total"))
                .and_then(|s| s.trim().parse::<u64>().ok())
                .filter(|&v| v > 0);
            let uevent = read_small_text(&dev_dir.join("uevent"));
            raw_entries.push(LinuxDrmCardEntry {
                card_name: name,
                vendor_hex,
                device_hex,
                vram_total_bytes,
                uevent,
            });
        }
        raw_entries.sort_by(|a, b| a.card_name.cmp(&b.card_name));
        let mut gpus = parse_linux_drm_gpu_sysfs(&raw_entries);
        if gpus
            .iter()
            .any(|g| g.vendor_id == Some(0x10DE) && g.dedicated_vram_bytes.is_none())
        {
            let nvml = query_nvml_gpu();
            enrich_linux_gpus_with_nvml(&mut gpus, nvml.as_ref());
        }
        gpus
    }

    // -------------------------------------------------------------------------
    // Non-root Linux hardware telemetry (optional NVML dlopen + AMD DRM sysfs + thermal_zone)
    // -------------------------------------------------------------------------

    #[repr(C)]
    #[derive(Default)]
    struct NvmlUtilization {
        gpu: u32,
        memory: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct NvmlMemory {
        total: u64,
        free: u64,
        used: u64,
    }

    type NvmlInitV2Fn = unsafe extern "C" fn() -> i32;
    type NvmlShutdownFn = unsafe extern "C" fn() -> i32;
    type NvmlDeviceGetCountV2Fn = unsafe extern "C" fn(*mut u32) -> i32;
    type NvmlDeviceGetHandleByIndexV2Fn = unsafe extern "C" fn(u32, *mut *mut c_void) -> i32;
    type NvmlDeviceGetNameFn = unsafe extern "C" fn(*mut c_void, *mut c_char, u32) -> i32;
    type NvmlDeviceGetUtilizationRatesFn =
        unsafe extern "C" fn(*mut c_void, *mut NvmlUtilization) -> i32;
    type NvmlDeviceGetMemoryInfoFn = unsafe extern "C" fn(*mut c_void, *mut NvmlMemory) -> i32;
    type NvmlDeviceGetTemperatureFn = unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> i32;

    struct LinuxNvmlLibrary {
        handle: *mut c_void,
        shutdown: Option<NvmlShutdownFn>,
        device_get_count: NvmlDeviceGetCountV2Fn,
        device_get_handle: NvmlDeviceGetHandleByIndexV2Fn,
        device_get_name: NvmlDeviceGetNameFn,
        device_get_utilization: NvmlDeviceGetUtilizationRatesFn,
        device_get_memory: NvmlDeviceGetMemoryInfoFn,
        device_get_temperature: NvmlDeviceGetTemperatureFn,
    }

    // SAFETY: NVML library handle and function pointers are synchronized inside `NVML_INSTANCE` mutex.
    unsafe impl Send for LinuxNvmlLibrary {}

    impl Drop for LinuxNvmlLibrary {
        fn drop(&mut self) {
            if let Some(shutdown) = self.shutdown {
                // SAFETY: `nvmlInit_v2` succeeded during construction.
                let _ = unsafe { shutdown() };
            }
            if !self.handle.is_null() {
                // SAFETY: `handle` was opened by `dlopen` and is closed once here.
                let _ = unsafe { libc::dlclose(self.handle) };
            }
        }
    }

    unsafe fn load_sym<T: Copy>(handle: *mut c_void, name: &'static [u8]) -> Option<T> {
        // SAFETY: `name` is static NUL-terminated ASCII and `handle` is an open shared library.
        let sym = unsafe { libc::dlsym(handle, name.as_ptr().cast::<c_char>()) };
        if sym.is_null() || std::mem::size_of::<T>() != std::mem::size_of::<usize>() {
            return None;
        }
        // SAFETY: `sym` is a valid non-null C function pointer matching documented NVML ABI `T`.
        Some(unsafe { std::mem::transmute_copy(&sym) })
    }

    impl LinuxNvmlLibrary {
        fn try_load() -> Option<Self> {
            // Only load by standard SONAME (never relative CWD paths).
            const SONAME: &[u8] = b"libnvidia-ml.so.1\0";
            // SAFETY: Static NUL-terminated SONAME loaded with RTLD_LAZY | RTLD_LOCAL.
            let handle = unsafe {
                libc::dlopen(
                    SONAME.as_ptr().cast::<c_char>(),
                    libc::RTLD_LAZY | libc::RTLD_LOCAL,
                )
            };
            if handle.is_null() {
                return None;
            }

            let loaded = (|| {
                // SAFETY: All symbol names are static NUL-terminated NVML v2 symbols.
                unsafe {
                    let init: NvmlInitV2Fn = load_sym(handle, b"nvmlInit_v2\0")?;
                    let shutdown: Option<NvmlShutdownFn> = load_sym(handle, b"nvmlShutdown\0");
                    let device_get_count: NvmlDeviceGetCountV2Fn =
                        load_sym(handle, b"nvmlDeviceGetCount_v2\0")?;
                    let device_get_handle: NvmlDeviceGetHandleByIndexV2Fn =
                        load_sym(handle, b"nvmlDeviceGetHandleByIndex_v2\0")?;
                    let device_get_name: NvmlDeviceGetNameFn =
                        load_sym(handle, b"nvmlDeviceGetName\0")?;
                    let device_get_utilization: NvmlDeviceGetUtilizationRatesFn =
                        load_sym(handle, b"nvmlDeviceGetUtilizationRates\0")?;
                    let device_get_memory: NvmlDeviceGetMemoryInfoFn =
                        load_sym(handle, b"nvmlDeviceGetMemoryInfo\0")?;
                    let device_get_temperature: NvmlDeviceGetTemperatureFn =
                        load_sym(handle, b"nvmlDeviceGetTemperature\0")?;

                    if init() != 0 {
                        return None;
                    }
                    Some(Self {
                        handle,
                        shutdown,
                        device_get_count,
                        device_get_handle,
                        device_get_name,
                        device_get_utilization,
                        device_get_memory,
                        device_get_temperature,
                    })
                }
            })();

            if loaded.is_none() {
                // SAFETY: Release handle when symbol resolution or init failed.
                let _ = unsafe { libc::dlclose(handle) };
            }
            loaded
        }

        fn query_primary_gpu(&self) -> Option<LinuxGpuTelemetryReading> {
            let mut count: u32 = 0;
            // SAFETY: `count` is stack-allocated and NVML is initialized.
            if unsafe { (self.device_get_count)(&mut count) } != 0 || count == 0 {
                return None;
            }
            let mut dev: *mut c_void = std::ptr::null_mut();
            // SAFETY: Index 0 < `count`.
            if unsafe { (self.device_get_handle)(0, &mut dev) } != 0 || dev.is_null() {
                return None;
            }

            let mut name_buf = [0 as c_char; 96];
            // SAFETY: `name_buf` is 96 bytes and NUL-terminated below.
            let gpu_name = if unsafe {
                (self.device_get_name)(dev, name_buf.as_mut_ptr(), name_buf.len() as u32)
            } == 0
            {
                name_buf[95] = 0;
                // SAFETY: Guaranteed NUL-terminated within `name_buf`.
                unsafe { CStr::from_ptr(name_buf.as_ptr()) }
                    .to_str()
                    .ok()
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
            } else {
                None
            };

            let mut util = NvmlUtilization::default();
            // SAFETY: Valid `NvmlUtilization` struct pointer.
            let gpu_utilization_percent =
                if unsafe { (self.device_get_utilization)(dev, &mut util) } == 0 {
                    Some((util.gpu as f32).clamp(0.0, 100.0))
                } else {
                    None
                };

            let mut mem = NvmlMemory::default();
            // SAFETY: Valid `NvmlMemory` struct pointer.
            let (gpu_vram_used_bytes, gpu_vram_total_bytes) =
                if unsafe { (self.device_get_memory)(dev, &mut mem) } == 0 {
                    (Some(mem.used), Some(mem.total))
                } else {
                    (None, None)
                };

            let mut temp_c: u32 = 0;
            const NVML_TEMPERATURE_GPU: u32 = 0;
            // SAFETY: Valid `temp_c` pointer with `NVML_TEMPERATURE_GPU`.
            let gpu_temperature_celsius =
                if unsafe { (self.device_get_temperature)(dev, NVML_TEMPERATURE_GPU, &mut temp_c) }
                    == 0
                {
                    sanitize_nvml_temperature_celsius(temp_c)
                } else {
                    None
                };

            Some(LinuxGpuTelemetryReading {
                gpu_name,
                gpu_utilization_percent,
                gpu_vram_used_bytes,
                gpu_vram_total_bytes,
                gpu_temperature_celsius,
                gpu_source: Some("nvml".to_owned()),
                gpu_temp_source: gpu_temperature_celsius.map(|_| "nvml".to_owned()),
            })
        }
    }

    static NVML_INSTANCE: OnceLock<Option<Mutex<LinuxNvmlLibrary>>> = OnceLock::new();

    fn query_nvml_gpu() -> Option<LinuxGpuTelemetryReading> {
        let cell = NVML_INSTANCE.get_or_init(|| LinuxNvmlLibrary::try_load().map(Mutex::new));
        let mutex = cell.as_ref()?;
        let guard = mutex.lock().ok()?;
        guard.query_primary_gpu()
    }

    fn query_drm_sysfs_gpu_telemetry() -> Option<LinuxGpuTelemetryReading> {
        let dir = Path::new("/sys/class/drm");
        let read_dir = fs::read_dir(dir).ok()?;
        let mut cards: Vec<PathBuf> = read_dir
            .take(MAX_SYSFS_ENTRIES)
            .flatten()
            .filter(|e| is_drm_card_name(&e.file_name().to_string_lossy()))
            .map(|e| e.path())
            .collect();
        cards.sort();

        for card in cards {
            let dev_dir = card.join("device");
            let busy = read_small_text(&dev_dir.join("gpu_busy_percent"))
                .and_then(|s| s.trim().parse::<f32>().ok())
                .map(|v| v.clamp(0.0, 100.0));
            let vram_used = read_small_text(&dev_dir.join("mem_info_vram_used"))
                .and_then(|s| s.trim().parse::<u64>().ok());
            let vram_total = read_small_text(&dev_dir.join("mem_info_vram_total"))
                .and_then(|s| s.trim().parse::<u64>().ok())
                .filter(|&v| v > 0);
            let mut gpu_temp: Option<f32> = None;
            if let Ok(hwmons) = fs::read_dir(dev_dir.join("hwmon")) {
                for hwmon in hwmons.take(8).flatten() {
                    if let Some(raw) = read_small_text(&hwmon.path().join("temp1_input"))
                        && let Some(c) = parse_linux_thermal_millidegrees(&raw)
                    {
                        gpu_temp = Some(c);
                        break;
                    }
                }
            }

            if busy.is_some() || vram_used.is_some() || gpu_temp.is_some() {
                let vendor = parse_hex_u32(read_small_text(&dev_dir.join("vendor")).as_deref())
                    .and_then(vendor_name_from_pci_id);
                let device_id = parse_hex_u32(read_small_text(&dev_dir.join("device")).as_deref());
                let gpu_name = match (vendor.as_deref(), device_id) {
                    (Some(v), Some(d)) => Some(format!("{v} GPU [{d:04x}]")),
                    (Some(v), None) => Some(format!("{v} GPU")),
                    _ => None,
                };
                return Some(LinuxGpuTelemetryReading {
                    gpu_name,
                    gpu_utilization_percent: busy,
                    gpu_vram_used_bytes: vram_used,
                    gpu_vram_total_bytes: vram_total,
                    gpu_temperature_celsius: gpu_temp,
                    gpu_source: Some("linux_drm_sysfs".to_owned()),
                    gpu_temp_source: gpu_temp.map(|_| "linux_drm_hwmon".to_owned()),
                });
            }
        }
        None
    }

    fn query_thermal_zone_temp() -> Option<f32> {
        let dir = Path::new("/sys/class/thermal");
        let read_dir = fs::read_dir(dir).ok()?;
        let mut temps = Vec::new();
        for item in read_dir.take(MAX_SYSFS_ENTRIES).flatten() {
            let name = item.file_name().to_string_lossy().into_owned();
            if !name.starts_with("thermal_zone") {
                continue;
            }
            if let Some(raw) = read_small_text(&item.path().join("temp"))
                && let Some(c) = parse_linux_thermal_millidegrees(&raw)
            {
                temps.push(c);
            }
        }
        temps.into_iter().reduce(f32::max)
    }

    pub fn query_hardware_telemetry() -> HardwareTelemetrySample {
        let sys_temp = query_thermal_zone_temp();
        let gpu = query_nvml_gpu().or_else(query_drm_sysfs_gpu_telemetry);
        build_linux_hardware_telemetry(gpu, sys_temp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use speedia_core::hardware::GpuKind;

    #[test]
    fn parses_powerprofilesctl_get_and_list_including_degraded() {
        let active = parse_powerprofilesctl_get("balanced\n").expect("active balanced");
        assert_eq!(active.id, "balanced");
        assert_eq!(active.name, "Balanced");
        assert_eq!(parse_powerprofilesctl_get("invalid-mode"), None);

        let list_ok = "\
  performance:
    CpuDriver:  amd_pstate
    PlatformDriver: placeholder
    Degraded:   no

* balanced:
    CpuDriver:  amd_pstate
    PlatformDriver: placeholder

  power-saver:
    CpuDriver:  amd_pstate
    PlatformDriver: placeholder
";
        let detailed = parse_powerprofilesctl_list_detailed(list_ok);
        assert_eq!(detailed.len(), 3);
        assert!(detailed[1].active);
        assert!(!detailed[0].degraded);
        assert_eq!(
            select_non_degraded_linux_performance_id(&detailed).as_deref(),
            Some("performance")
        );

        let list_degraded = "\
  performance:
    Driver:     platform_profile
    Degraded:   yes (lap-detected)

* balanced:
    Driver:     platform_profile
";
        let detailed_deg = parse_powerprofilesctl_list_detailed(list_degraded);
        assert_eq!(detailed_deg.len(), 2);
        assert!(detailed_deg[0].degraded);
        assert_eq!(
            select_non_degraded_linux_performance_id(&detailed_deg),
            None,
            "degraded performance profile must not be auto-selected"
        );
        // `parse_powerprofilesctl_list` + `select_linux_high_performance_plan_id` must agree (H5-08).
        let plans_from_list = parse_powerprofilesctl_list(list_degraded);
        assert_eq!(
            select_linux_high_performance_plan_id(&plans_from_list),
            None,
            "degraded performance profile must be filtered in snapshot selection too"
        );
        let non_degraded_none = "\
  balanced:\n\
    CpuDriver: amd_pstate\n\
* performance:\n\
    Degraded:   none\n";
        let none_plans = parse_powerprofilesctl_list(non_degraded_none);
        assert_eq!(
            select_linux_high_performance_plan_id(&none_plans).as_deref(),
            Some("performance")
        );
    }

    #[test]
    fn parses_sysfs_power_supplies_accurately() {
        let ac = vec![
            SysfsPowerSupplyEntry {
                supply_type: "Mains".to_owned(),
                online: Some(1),
                status: None,
            },
            SysfsPowerSupplyEntry {
                supply_type: "Battery".to_owned(),
                online: None,
                status: Some("Charging".to_owned()),
            },
        ];
        assert_eq!(parse_sysfs_power_supplies(&ac), PowerSource::Ac);

        let battery = vec![
            SysfsPowerSupplyEntry {
                supply_type: "Mains".to_owned(),
                online: Some(0),
                status: None,
            },
            SysfsPowerSupplyEntry {
                supply_type: "Battery".to_owned(),
                online: None,
                status: Some("Discharging".to_owned()),
            },
        ];
        assert_eq!(parse_sysfs_power_supplies(&battery), PowerSource::Battery);

        assert_eq!(parse_sysfs_power_supplies(&[]), PowerSource::Unknown);
    }

    #[test]
    fn maps_unix_nice_values_safely_without_realtime() {
        assert_eq!(priority_to_unix_nice(ProcessPriority::Normal), 0);
        assert_eq!(priority_to_unix_nice(ProcessPriority::AboveNormal), -5);
        assert_eq!(priority_to_unix_nice(ProcessPriority::High), -10);

        assert_eq!(unix_nice_to_priority(0), Ok(ProcessPriority::Normal));
        assert_eq!(unix_nice_to_priority(-5), Ok(ProcessPriority::AboveNormal));
        assert_eq!(unix_nice_to_priority(-10), Ok(ProcessPriority::High));
        assert!(unix_nice_to_priority(10).is_err());
        assert!(unix_nice_to_priority(-19).is_err());

        // RLIMIT_NICE thresholds (H5-07 / D44).
        assert!(linux_rlimit_allows_priority(
            0,
            false,
            ProcessPriority::Normal
        ));
        assert!(!linux_rlimit_allows_priority(
            0,
            false,
            ProcessPriority::AboveNormal
        ));
        assert!(!linux_rlimit_allows_priority(
            24,
            false,
            ProcessPriority::AboveNormal
        ));
        assert!(linux_rlimit_allows_priority(
            25,
            false,
            ProcessPriority::AboveNormal
        ));
        assert!(!linux_rlimit_allows_priority(
            29,
            false,
            ProcessPriority::High
        ));
        assert!(linux_rlimit_allows_priority(
            30,
            false,
            ProcessPriority::High
        ));
        assert!(linux_rlimit_allows_priority(0, true, ProcessPriority::High));
    }

    #[test]
    fn parses_linux_proc_stat_with_spaces_and_parentheses_in_comm() {
        // Real /proc/<pid>/stat format: pid (comm) state ppid pgrp session tty_nr tpgid flags minflt cminflt majflt cmajflt utime stime cutime cstime priority nice num_threads itrealvalue starttime ...
        let stat_line = "4242 (llama (server) v2) S 1 4242 4242 0 -1 4194304 100 0 0 0 10 5 0 0 20 0 8 0 9876543 123456 500";
        let (state, starttime) =
            parse_proc_stat_identity(stat_line).expect("parse proc stat with parens in comm");
        assert_eq!(state, 'S');
        assert_eq!(starttime, 9_876_543);

        let zombie =
            "4242 (llama-server) Z 1 4242 4242 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 9876543 0 0";
        assert_eq!(parse_proc_stat_identity(zombie), None);
        assert!(!unix_kill_zero_indicates_owned_process(-1, 1)); // EPERM
        assert!(!unix_kill_zero_indicates_owned_process(-1, 3)); // ESRCH
        assert!(unix_kill_zero_indicates_owned_process(0, 0));
    }

    #[test]
    fn parses_linux_drm_sysfs_gpus_and_deduplicates_slots() {
        let entries = vec![
            LinuxDrmCardEntry {
                card_name: "card0".to_owned(),
                vendor_hex: Some("0x1002\n".to_owned()),
                device_hex: Some("0x15e7\n".to_owned()),
                vram_total_bytes: Some(512 * 1024 * 1024),
                uevent: Some("DRIVER=amdgpu\nPCI_SLOT_NAME=0000:04:00.0\n".to_owned()),
            },
            LinuxDrmCardEntry {
                card_name: "card1".to_owned(),
                vendor_hex: Some("0x10de\n".to_owned()),
                device_hex: Some("0x2684\n".to_owned()),
                vram_total_bytes: Some(24 * 1024 * 1024 * 1024),
                uevent: Some("DRIVER=nvidia\nPCI_SLOT_NAME=0000:01:00.0\n".to_owned()),
            },
            // Duplicate PCI slot entry must be skipped
            LinuxDrmCardEntry {
                card_name: "card2".to_owned(),
                vendor_hex: Some("0x10de\n".to_owned()),
                device_hex: Some("0x2684\n".to_owned()),
                vram_total_bytes: Some(24 * 1024 * 1024 * 1024),
                uevent: Some("DRIVER=nvidia\nPCI_SLOT_NAME=0000:01:00.0\n".to_owned()),
            },
        ];
        let gpus = parse_linux_drm_gpu_sysfs(&entries);
        assert_eq!(gpus.len(), 2);
        assert_eq!(gpus[0].vendor.as_deref(), Some("AMD"));
        assert_eq!(gpus[0].kind, GpuKind::Integrated);
        assert_eq!(gpus[1].vendor.as_deref(), Some("NVIDIA"));
        assert_eq!(gpus[1].kind, GpuKind::Dedicated);
        assert_eq!(gpus[1].dedicated_vram_bytes, Some(24 * 1024 * 1024 * 1024));

        // Enrich NVIDIA entry lacking sysfs VRAM without touching AMD/Intel adapters (H5-10).
        let mut mixed = vec![
            SystemGpuInfo {
                name: "AMD GPU [15e7] (amdgpu)".to_owned(),
                vendor: Some("AMD".to_owned()),
                vendor_id: Some(0x1002),
                device_id: Some(0x15e7),
                kind: GpuKind::Integrated,
                dedicated_vram_bytes: Some(512 * 1024 * 1024),
                shared_memory_bytes: None,
            },
            SystemGpuInfo {
                name: "NVIDIA GPU [2684] (nvidia)".to_owned(),
                vendor: Some("NVIDIA".to_owned()),
                vendor_id: Some(0x10DE),
                device_id: Some(0x2684),
                kind: GpuKind::Dedicated,
                dedicated_vram_bytes: None,
                shared_memory_bytes: None,
            },
        ];
        let nvml = LinuxGpuTelemetryReading {
            gpu_name: Some("NVIDIA GeForce RTX 4090".to_owned()),
            gpu_vram_total_bytes: Some(24 * 1024 * 1024 * 1024),
            ..LinuxGpuTelemetryReading::default()
        };
        enrich_linux_gpus_with_nvml(&mut mixed, Some(&nvml));
        assert_eq!(mixed[0].name, "AMD GPU [15e7] (amdgpu)");
        assert_eq!(mixed[1].name, "NVIDIA GeForce RTX 4090");
        assert_eq!(mixed[1].dedicated_vram_bytes, Some(24 * 1024 * 1024 * 1024));
    }

    #[test]
    fn parses_linux_thermal_millidegrees_and_builds_telemetry() {
        assert_eq!(parse_linux_thermal_millidegrees("54320\n"), Some(54.3));
        assert_eq!(parse_linux_thermal_millidegrees("102400"), Some(102.4));
        assert_eq!(parse_linux_thermal_millidegrees("115000"), Some(115.0));
        assert_eq!(parse_linux_thermal_millidegrees("120000"), None);
        assert_eq!(parse_linux_thermal_millidegrees("0"), None);
        assert_eq!(parse_linux_thermal_millidegrees("150000"), None);

        assert_eq!(sanitize_nvml_temperature_celsius(0), None);
        assert_eq!(sanitize_nvml_temperature_celsius(1), Some(1.0));
        assert_eq!(sanitize_nvml_temperature_celsius(65), Some(65.0));
        assert_eq!(sanitize_nvml_temperature_celsius(130), Some(130.0));
        assert_eq!(sanitize_nvml_temperature_celsius(131), None);

        let sample = build_linux_hardware_telemetry(
            Some(LinuxGpuTelemetryReading {
                gpu_name: Some("AMD GPU [744c]".to_owned()),
                gpu_utilization_percent: Some(72.0),
                gpu_vram_used_bytes: Some(4 * 1024 * 1024 * 1024),
                gpu_vram_total_bytes: Some(16 * 1024 * 1024 * 1024),
                gpu_temperature_celsius: Some(61.5),
                gpu_source: Some("linux_drm_sysfs".to_owned()),
                gpu_temp_source: Some("linux_drm_hwmon".to_owned()),
            }),
            Some(48.0),
        );
        assert_eq!(sample.gpu_utilization_percent.as_option(), Some(&72.0));
        assert_eq!(sample.gpu_temperature_celsius.as_option(), Some(&61.5));
        assert_eq!(sample.system_temperature_celsius.as_option(), Some(&48.0));
        assert_eq!(sample.gpu_source.as_deref(), Some("linux_drm_sysfs"));

        let empty = build_linux_hardware_telemetry(None, None);
        assert!(!empty.gpu_utilization_percent.is_known());
        assert_eq!(
            empty.gpu_utilization_unavailable_code,
            Some(TelemetryUnavailableCode::GpuTelemetryUnavailable)
        );
        assert_eq!(
            empty.system_temperature_unavailable_code,
            Some(TelemetryUnavailableCode::SystemTemperatureUnavailable)
        );
    }
}
