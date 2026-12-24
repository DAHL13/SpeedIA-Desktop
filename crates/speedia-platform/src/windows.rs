use speedia_core::hardware::{RamHardwareDetails, SystemGpuInfo};
use speedia_core::telemetry::{HardwareTelemetrySample, TelemetryUnavailableCode};

use crate::{Platform, PlatformError, PowerPlan, PowerSource, ProcessIdentity, ProcessPriority};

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
    speedia_core::restore::is_valid_power_guid(id)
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

    Some(PowerPlan {
        id,
        name,
        degraded: false,
    })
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

    fn select_high_performance_from_plans(&self, plans: &[PowerPlan]) -> Option<String> {
        select_high_performance_plan_id(plans)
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

    fn process_identity(&self, pid: u32) -> Option<ProcessIdentity> {
        #[cfg(target_os = "windows")]
        {
            win32_impl::query_process_identity(pid)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = pid;
            None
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

    fn hardware_telemetry(&self) -> HardwareTelemetrySample {
        #[cfg(target_os = "windows")]
        {
            win32_impl::query_hardware_telemetry()
        }
        #[cfg(not(target_os = "windows"))]
        {
            HardwareTelemetrySample::all_unavailable(
                "Windows telemetry sensors are only available on Windows hosts.",
                TelemetryUnavailableCode::PlatformUnsupported,
            )
        }
    }
}

/// Aggregates Windows PDH `\GPU Engine(*)\Utilization Percentage` instance values into a
/// Task-Manager-equivalent overall GPU utilization percentage (`0.0..=100.0`).
///
/// Groups instances by `(luid, engtype)` so concurrent processes sharing the same engine type
/// add together while distinct engine classes (e.g. `3D`, `Compute`, `Copy`) take the max.
pub fn aggregate_pdh_gpu_engine_utilization(items: &[(String, f64)]) -> Option<f32> {
    if items.is_empty() {
        return None;
    }
    let mut by_engine_group: std::collections::HashMap<(String, String), f64> =
        std::collections::HashMap::new();
    let mut valid_count = 0_usize;

    for (name, val) in items {
        if !val.is_finite() || *val < 0.0 {
            continue;
        }
        valid_count = valid_count.saturating_add(1);
        let lower = name.to_ascii_lowercase();
        let luid = extract_pdh_token(&lower, "luid_").unwrap_or_else(|| "default".to_owned());
        let engtype = extract_pdh_token(&lower, "engtype_").unwrap_or_else(|| "other".to_owned());
        let entry = by_engine_group.entry((luid, engtype)).or_insert(0.0);
        *entry += *val;
    }

    if valid_count == 0 {
        return None;
    }
    let peak = by_engine_group
        .values()
        .copied()
        .fold(0.0_f64, f64::max)
        .clamp(0.0, 100.0);
    Some(((peak * 10.0).round() / 10.0) as f32)
}

fn extract_pdh_token(lower_name: &str, marker: &str) -> Option<String> {
    let start = lower_name.find(marker)? + marker.len();
    let rest = &lower_name[start..];
    if marker == "luid_" {
        // Format: luid_0x00000000_0x00013527_phys_0...
        let end = rest.find("_phys_").unwrap_or(rest.len());
        let tok = &rest[..end];
        (!tok.is_empty()).then(|| tok.to_owned())
    } else {
        // Format: ..._engtype_3d (runs to end of instance name)
        let tok = rest.trim();
        (!tok.is_empty()).then(|| tok.to_owned())
    }
}

#[cfg(target_os = "windows")]
mod win32_impl {
    use std::collections::HashSet;
    use std::ffi::OsString;
    use std::io::Read;
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, ExitStatus, Stdio};
    use std::time::{Duration, Instant};

    use serde::Deserialize;
    use speedia_core::hardware::{
        WmiMemoryModule, classify_gpu_kind, interpret_wmi_physical_memory,
    };
    use windows::Win32::Foundation::{
        CloseHandle, ERROR_INSUFFICIENT_BUFFER, FILETIME, HANDLE, WAIT_EVENT, WAIT_TIMEOUT,
    };
    use windows::Win32::Globalization::{
        GetOEMCP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS, MultiByteToWideChar,
    };
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, DXGI_ADAPTER_DESC1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_ERROR_NOT_FOUND,
        IDXGIAdapter1, IDXGIFactory1,
    };
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
    use windows::Win32::System::Threading::{
        ABOVE_NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS, GetPriorityClass,
        GetProcessTimes, HIGH_PRIORITY_CLASS, IDLE_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS,
        OpenProcess, PROCESS_CREATION_FLAGS, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_SET_INFORMATION, PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW, SetPriorityClass,
        WaitForSingleObject,
    };
    use windows::core::PWSTR;
    use wmi::WMIConnection;

    use super::*;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const POWERCFG_TIMEOUT: Duration = Duration::from_secs(10);
    const POWERCFG_MAX_OUTPUT_BYTES: usize = 256 * 1024;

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

    /// Resolves `%SystemRoot%\System32\powercfg.exe` via `GetSystemDirectoryW` to prevent binary planting.
    pub(super) fn resolve_powercfg_path() -> Result<PathBuf, PlatformError> {
        let dir = resolve_system32_dir()?;
        let candidate = dir.join("powercfg.exe");
        if !candidate.is_absolute() || !candidate.is_file() {
            return Err(PlatformError::CommandFailed(format!(
                "system powercfg executable not found at '{}'",
                candidate.display()
            )));
        }
        Ok(candidate)
    }

    pub(super) fn resolve_system32_dir() -> Result<PathBuf, PlatformError> {
        // SAFETY: Passing `None` queries the required buffer size (in UTF-16 code units, including NUL).
        let required = unsafe { GetSystemDirectoryW(None) };
        if required == 0 {
            return Err(PlatformError::CommandFailed(
                "GetSystemDirectoryW failed while resolving System32".to_owned(),
            ));
        }

        let mut buf = vec![0_u16; required as usize];
        // SAFETY: `buf` has space for `required` UTF-16 code units.
        let written = unsafe { GetSystemDirectoryW(Some(&mut buf)) };
        if written == 0 || written >= required {
            return Err(PlatformError::CommandFailed(
                "GetSystemDirectoryW returned an invalid directory length".to_owned(),
            ));
        }

        let dir = PathBuf::from(OsString::from_wide(&buf[..written as usize]));
        if !dir.is_absolute() {
            return Err(PlatformError::CommandFailed(format!(
                "GetSystemDirectoryW returned a non-absolute path: '{}'",
                dir.display()
            )));
        }
        Ok(dir)
    }

    /// Decodes raw bytes emitted by a `CREATE_NO_WINDOW` console utility using the given Windows code page.
    pub(super) fn decode_windows_oem_bytes(bytes: &[u8], code_page: u32) -> String {
        if bytes.is_empty() {
            return String::new();
        }
        if i32::try_from(bytes.len()).is_err() {
            return String::from_utf8_lossy(bytes).into_owned();
        }

        // SAFETY: Querying required UTF-16 buffer length for valid `bytes` slice.
        let required = unsafe {
            MultiByteToWideChar(code_page, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), bytes, None)
        };
        if required <= 0 {
            return String::from_utf8_lossy(bytes).into_owned();
        }

        let mut wide = vec![0_u16; required as usize];
        // SAFETY: `wide` is allocated with `required` UTF-16 code units.
        let written = unsafe {
            MultiByteToWideChar(
                code_page,
                MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0),
                bytes,
                Some(&mut wide),
            )
        };
        if written <= 0 {
            return String::from_utf8_lossy(bytes).into_owned();
        }

        String::from_utf16_lossy(&wide[..written as usize])
    }

    fn read_bounded_pipe<R: Read>(mut reader: R, max_bytes: usize) -> Vec<u8> {
        let mut out = Vec::new();
        let mut chunk = [0_u8; 4096];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    if out.len() < max_bytes {
                        let remaining = max_bytes - out.len();
                        out.extend_from_slice(&chunk[..n.min(remaining)]);
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        out
    }

    pub(super) fn run_command_with_timeout(
        program: &Path,
        args: &[&str],
        timeout: Duration,
    ) -> Result<(ExitStatus, Vec<u8>, Vec<u8>), PlatformError> {
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|err| {
                PlatformError::CommandFailed(format!(
                    "failed to spawn '{}': {err}",
                    program.display()
                ))
            })?;

        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let stdout_handle = std::thread::spawn(move || {
            stdout_pipe
                .map(|r| read_bounded_pipe(r, POWERCFG_MAX_OUTPUT_BYTES))
                .unwrap_or_default()
        });
        let stderr_handle = std::thread::spawn(move || {
            stderr_pipe
                .map(|r| read_bounded_pipe(r, POWERCFG_MAX_OUTPUT_BYTES))
                .unwrap_or_default()
        });

        let start = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {
                    if start.elapsed() >= timeout {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = stdout_handle.join();
                        let _ = stderr_handle.join();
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
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_handle.join();
                    let _ = stderr_handle.join();
                    return Err(PlatformError::CommandFailed(format!(
                        "failed while waiting for '{}': {err}",
                        program.display()
                    )));
                }
            }
        };

        let stdout = stdout_handle.join().unwrap_or_default();
        let stderr = stderr_handle.join().unwrap_or_default();
        Ok((status, stdout, stderr))
    }

    pub(super) fn run_powercfg(args: &[&str]) -> Result<String, PlatformError> {
        let powercfg_path = resolve_powercfg_path()?;
        let (status, stdout_bytes, stderr_bytes) =
            run_command_with_timeout(&powercfg_path, args, POWERCFG_TIMEOUT)?;

        // SAFETY: `GetOEMCP` takes no pointers and returns the system OEM code page used by
        // `CREATE_NO_WINDOW` console utilities such as `powercfg.exe`.
        let oem_cp = unsafe { GetOEMCP() };
        let stdout = decode_windows_oem_bytes(&stdout_bytes, oem_cp);
        if !status.success() {
            let stderr = decode_windows_oem_bytes(&stderr_bytes, oem_cp);
            let detail = if stderr.trim().is_empty() {
                stdout.trim()
            } else {
                stderr.trim()
            };
            return Err(PlatformError::CommandFailed(format!(
                "powercfg {} failed ({}): {}",
                args.join(" "),
                status,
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

    pub(super) fn map_win32_priority_class(
        raw_class: u32,
    ) -> Result<ProcessPriority, PlatformError> {
        if raw_class == HIGH_PRIORITY_CLASS.0 {
            Ok(ProcessPriority::High)
        } else if raw_class == ABOVE_NORMAL_PRIORITY_CLASS.0 {
            Ok(ProcessPriority::AboveNormal)
        } else if raw_class == NORMAL_PRIORITY_CLASS.0 {
            Ok(ProcessPriority::Normal)
        } else if raw_class == BELOW_NORMAL_PRIORITY_CLASS.0 {
            Err(PlatformError::InvalidState(
                "process has BELOW_NORMAL_PRIORITY_CLASS (below SpeedIA's managed priority levels)"
                    .to_owned(),
            ))
        } else if raw_class == IDLE_PRIORITY_CLASS.0 {
            Err(PlatformError::InvalidState(
                "process has IDLE_PRIORITY_CLASS (below SpeedIA's managed priority levels)"
                    .to_owned(),
            ))
        } else {
            Err(PlatformError::InvalidState(format!(
                "process has unsupported Win32 priority class 0x{raw_class:08x}"
            )))
        }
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

        map_win32_priority_class(raw_class)
    }

    /// Pure liveness decision from `OpenProcess(PROCESS_SYNCHRONIZE, ...)` and
    /// `WaitForSingleObject(handle, 0)`.
    ///
    /// - `pid == 0` (System Idle Process) is never our engine (`false`).
    /// - `Err(_)` — including `ERROR_ACCESS_DENIED` (inaccessible SYSTEM/PPL PIDs) and
    ///   `ERROR_INVALID_PARAMETER` (non-existent PIDs) — is treated as `false` ("not our process").
    /// - `Ok(wait_event)` is `true` only when `wait_event == WAIT_TIMEOUT` (process still running);
    ///   `WAIT_OBJECT_0` (exited, regardless of exit code such as `STILL_ACTIVE == 259`),
    ///   `WAIT_FAILED`, `WAIT_ABANDONED`, or any other wait value returns `false`.
    pub(super) fn decide_process_running(
        pid: u32,
        probe: Result<WAIT_EVENT, windows::core::HRESULT>,
    ) -> bool {
        if pid == 0 {
            return false;
        }
        matches!(probe, Ok(event) if event == WAIT_TIMEOUT)
    }

    pub fn check_process_running(pid: u32) -> bool {
        if pid == 0 {
            return false;
        }

        // SAFETY: `OpenProcess` with `PROCESS_SYNCHRONIZE` allows `WaitForSingleObject(handle, 0)`
        // to check liveness accurately without the `STILL_ACTIVE == 259` exit-code collision.
        // `ERROR_ACCESS_DENIED` (e.g. SYSTEM/PPL PIDs) is treated as `false` ("not our process").
        let probe = match unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) } {
            Ok(handle) => {
                let handle = OwnedHandle(handle);
                // SAFETY: `handle.0` is a valid process handle opened with `PROCESS_SYNCHRONIZE`.
                Ok(unsafe { WaitForSingleObject(handle.0, 0) })
            }
            Err(err) => Err(err.code()),
        };

        decide_process_running(pid, probe)
    }

    pub fn query_process_identity(pid: u32) -> Option<ProcessIdentity> {
        if pid == 0 {
            return None;
        }

        // SAFETY: Opening with `PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION` lets us
        // verify the process is still running, read its creation `FILETIME`, and query its image path.
        let handle = unsafe {
            OpenProcess(
                PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
                false,
                pid,
            )
        }
        .ok()?;
        let handle = OwnedHandle(handle);

        // SAFETY: `handle.0` has `PROCESS_SYNCHRONIZE`.
        let wait_event = unsafe { WaitForSingleObject(handle.0, 0) };
        if !decide_process_running(pid, Ok(wait_event)) {
            return None;
        }

        let mut creation = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        // SAFETY: `handle.0` has `PROCESS_QUERY_LIMITED_INFORMATION` and all `FILETIME` pointers are valid.
        unsafe { GetProcessTimes(handle.0, &mut creation, &mut exit, &mut kernel, &mut user) }
            .ok()?;
        let created_at_100ns =
            (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime);

        let image_name = query_process_image_name(handle.0);

        Some(ProcessIdentity {
            pid,
            created_at_100ns,
            image_name,
        })
    }

    fn query_process_image_name(handle: HANDLE) -> Option<String> {
        let mut capacity: usize = 512;
        while capacity <= 32_768 {
            let mut buf = vec![0_u16; capacity];
            let mut size = u32::try_from(buf.len()).ok()?;
            // SAFETY: `buf` is valid for `size` UTF-16 code units and `handle` has limited query rights.
            match unsafe {
                QueryFullProcessImageNameW(
                    handle,
                    PROCESS_NAME_WIN32,
                    PWSTR(buf.as_mut_ptr()),
                    &mut size,
                )
            } {
                Ok(()) => {
                    let len = (size as usize).min(buf.len());
                    let path = String::from_utf16_lossy(&buf[..len]);
                    if !path.trim().is_empty() {
                        return Some(path);
                    }
                    return None;
                }
                Err(err) if err.code() == ERROR_INSUFFICIENT_BUFFER.to_hresult() => {
                    capacity *= 2;
                }
                Err(_) => return None,
            }
        }
        None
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

    const WMI_QUERY_TIMEOUT: Duration = Duration::from_secs(3);
    static RAM_DETAILS_CACHE: RamDetailsCache = RamDetailsCache::new();

    pub(super) struct RamDetailsCache {
        value: std::sync::OnceLock<RamHardwareDetails>,
        init_lock: std::sync::Mutex<()>,
    }

    impl RamDetailsCache {
        pub(super) const fn new() -> Self {
            Self {
                value: std::sync::OnceLock::new(),
                init_lock: std::sync::Mutex::new(()),
            }
        }

        pub(super) fn get_or_try_init<F>(
            &self,
            loader: F,
        ) -> Result<RamHardwareDetails, PlatformError>
        where
            F: FnOnce() -> Result<RamHardwareDetails, PlatformError>,
        {
            if let Some(cached) = self.value.get() {
                return Ok(cached.clone());
            }
            let _guard = self
                .init_lock
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(cached) = self.value.get() {
                return Ok(cached.clone());
            }
            let details = loader()?;
            let _ = self.value.set(details.clone());
            Ok(details)
        }
    }

    pub(super) fn run_with_timeout<T, F>(timeout: Duration, task: F) -> Result<T, PlatformError>
    where
        T: Send + 'static,
        F: FnOnce() -> Result<T, PlatformError> + Send + 'static,
    {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(task());
        });
        match rx.recv_timeout(timeout) {
            Ok(result) => result,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                Err(PlatformError::CommandFailed(format!(
                    "WMI hardware query timed out after {} ms",
                    timeout.as_millis()
                )))
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                Err(PlatformError::CommandFailed(
                    "WMI worker thread terminated unexpectedly".to_owned(),
                ))
            }
        }
    }

    pub(super) fn dxgi_adapter_dedup_key(luid_high: i32, luid_low: u32) -> (i32, u32) {
        (luid_high, luid_low)
    }

    pub fn query_ram_hardware_details() -> Result<RamHardwareDetails, PlatformError> {
        RAM_DETAILS_CACHE.get_or_try_init(|| {
            // Run COM/WMI on a fresh thread with a bounded timeout so apartment threading matches
            // regardless of caller thread and a stalled Winmgmt service cannot freeze the UI.
            run_with_timeout(WMI_QUERY_TIMEOUT, || {
                let wmi_con = WMIConnection::new().map_err(|err| {
                    PlatformError::CommandFailed(format!("WMI connection failed: {err}"))
                })?;
                let rows: Vec<Win32PhysicalMemoryRow> = wmi_con
                    .raw_query(
                        "SELECT Capacity, ConfiguredClockSpeed, Speed, SMBIOSMemoryType, MemoryType, DeviceLocator, BankLabel FROM Win32_PhysicalMemory",
                    )
                    .map_err(|err| {
                        PlatformError::CommandFailed(format!(
                            "Win32_PhysicalMemory query failed: {err}"
                        ))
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
            })
        })
    }

    const MAX_DXGI_ADAPTERS: u32 = 64;

    pub fn query_system_gpus() -> Result<Vec<SystemGpuInfo>, PlatformError> {
        // SAFETY: `CreateDXGIFactory1` returns a valid `IDXGIFactory1` or an error.
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.map_err(|err| {
            PlatformError::CommandFailed(format!("CreateDXGIFactory1 failed: {err}"))
        })?;

        let mut gpus = Vec::new();
        let mut seen = HashSet::new();

        for index in 0..MAX_DXGI_ADAPTERS {
            // SAFETY: `index` is bounded and incremented sequentially until `DXGI_ERROR_NOT_FOUND`.
            let adapter: IDXGIAdapter1 = match unsafe { factory.EnumAdapters1(index) } {
                Ok(adapter) => adapter,
                Err(err) if err.code() == DXGI_ERROR_NOT_FOUND => break,
                Err(err) => {
                    tracing::warn!("DXGI EnumAdapters1({index}) failed unexpectedly: {err}");
                    break;
                }
            };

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

            let dedup_key =
                dxgi_adapter_dedup_key(desc.AdapterLuid.HighPart, desc.AdapterLuid.LowPart);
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

    // -------------------------------------------------------------------------
    // Stage 6 Hardware Telemetry: Optional dynamic NVML + non-admin Windows PDH
    // -------------------------------------------------------------------------

    use std::ffi::{CStr, OsStr, c_char, c_void};
    use std::os::windows::ffi::OsStrExt;
    use std::sync::{Mutex, OnceLock};

    use speedia_core::hardware::Detected;
    use speedia_core::telemetry::parse_acpi_kelvin_to_celsius;
    use windows::Win32::Foundation::{FreeLibrary, HMODULE};
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
    };
    use windows::Win32::System::Performance::{
        PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA,
        PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
        PdhOpenQueryW,
    };
    use windows::core::{PCSTR, PCWSTR};

    const PDH_CSTATUS_VALID_DATA: u32 = 0x0000_0000;
    const PDH_CSTATUS_NEW_DATA: u32 = 0x0000_0001;
    const MAX_PDH_ARRAY_BUFFER_BYTES: usize = 1024 * 1024;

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

    struct NvmlLibrary {
        module: HMODULE,
        shutdown: Option<NvmlShutdownFn>,
        device_get_count: NvmlDeviceGetCountV2Fn,
        device_get_handle: NvmlDeviceGetHandleByIndexV2Fn,
        device_get_name: NvmlDeviceGetNameFn,
        device_get_utilization: NvmlDeviceGetUtilizationRatesFn,
        device_get_memory: NvmlDeviceGetMemoryInfoFn,
        device_get_temperature: NvmlDeviceGetTemperatureFn,
    }

    // SAFETY: NVML library handles and C function pointers are process-wide and synchronized
    // behind a `Mutex` in `NVML_INSTANCE`.
    unsafe impl Send for NvmlLibrary {}

    impl Drop for NvmlLibrary {
        fn drop(&mut self) {
            if let Some(shutdown) = self.shutdown {
                // SAFETY: `nvmlInit_v2` succeeded during construction.
                let _ = unsafe { shutdown() };
            }
            if !self.module.is_invalid() {
                // SAFETY: `module` was loaded via `LoadLibraryExW` and is freed once here.
                let _ = unsafe { FreeLibrary(self.module) };
            }
        }
    }

    fn wide_nul(s: &str) -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    unsafe fn load_nvml_symbol<T: Copy>(module: HMODULE, name: &'static [u8]) -> Option<T> {
        // SAFETY: `name` is a static NUL-terminated ASCII symbol name and `module` is a loaded DLL.
        let proc = unsafe { GetProcAddress(module, PCSTR(name.as_ptr())) }?;
        if std::mem::size_of::<T>() != std::mem::size_of::<usize>() {
            return None;
        }
        // SAFETY: `proc` is a valid non-null function pointer returned by `GetProcAddress`,
        // transmuted to the exact documented NVML C ABI function pointer type `T`.
        Some(unsafe { std::mem::transmute_copy(&proc) })
    }

    impl NvmlLibrary {
        fn try_load() -> Option<Self> {
            let dll_name = wide_nul("nvml.dll");
            // SAFETY: `LOAD_LIBRARY_SEARCH_SYSTEM32` restricts search strictly to System32,
            // preventing CWD DLL planting.
            let module = unsafe {
                LoadLibraryExW(
                    PCWSTR(dll_name.as_ptr()),
                    None,
                    LOAD_LIBRARY_SEARCH_SYSTEM32,
                )
            }
            .ok()?;

            let loaded = (|| {
                // SAFETY: All symbol names are static NUL-terminated ASCII NVML v2 exports.
                unsafe {
                    let init: NvmlInitV2Fn = load_nvml_symbol(module, b"nvmlInit_v2\0")?;
                    let shutdown: Option<NvmlShutdownFn> =
                        load_nvml_symbol(module, b"nvmlShutdown\0");
                    let device_get_count: NvmlDeviceGetCountV2Fn =
                        load_nvml_symbol(module, b"nvmlDeviceGetCount_v2\0")?;
                    let device_get_handle: NvmlDeviceGetHandleByIndexV2Fn =
                        load_nvml_symbol(module, b"nvmlDeviceGetHandleByIndex_v2\0")?;
                    let device_get_name: NvmlDeviceGetNameFn =
                        load_nvml_symbol(module, b"nvmlDeviceGetName\0")?;
                    let device_get_utilization: NvmlDeviceGetUtilizationRatesFn =
                        load_nvml_symbol(module, b"nvmlDeviceGetUtilizationRates\0")?;
                    let device_get_memory: NvmlDeviceGetMemoryInfoFn =
                        load_nvml_symbol(module, b"nvmlDeviceGetMemoryInfo\0")?;
                    let device_get_temperature: NvmlDeviceGetTemperatureFn =
                        load_nvml_symbol(module, b"nvmlDeviceGetTemperature\0")?;

                    if init() != 0 {
                        return None;
                    }
                    Some(Self {
                        module,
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
                // SAFETY: `module` was loaded above and initialization failed; release it.
                let _ = unsafe { FreeLibrary(module) };
            }
            loaded
        }

        fn query_primary_gpu(&self) -> Option<NvmlGpuReading> {
            let mut count: u32 = 0;
            // SAFETY: `count` is stack-allocated and NVML was initialized.
            if unsafe { (self.device_get_count)(&mut count) } != 0 || count == 0 {
                return None;
            }
            let mut handle: *mut c_void = std::ptr::null_mut();
            // SAFETY: Index 0 is strictly `< count`.
            if unsafe { (self.device_get_handle)(0, &mut handle) } != 0 || handle.is_null() {
                return None;
            }

            let mut name_buf = [0_i8; 96];
            // SAFETY: `name_buf` has 96 bytes and NVML writes a NUL-terminated ASCII/UTF-8 string.
            let name = if unsafe {
                (self.device_get_name)(handle, name_buf.as_mut_ptr(), name_buf.len() as u32)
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
            // SAFETY: `util` is a valid `NvmlUtilization` struct.
            let gpu_util = if unsafe { (self.device_get_utilization)(handle, &mut util) } == 0 {
                Some((util.gpu as f32).clamp(0.0, 100.0))
            } else {
                None
            };

            let mut mem = NvmlMemory::default();
            // SAFETY: `mem` is a valid `NvmlMemory` struct.
            let (vram_used, vram_total) =
                if unsafe { (self.device_get_memory)(handle, &mut mem) } == 0 {
                    (Some(mem.used), Some(mem.total))
                } else {
                    (None, None)
                };

            let mut temp_c: u32 = 0;
            const NVML_TEMPERATURE_GPU: u32 = 0;
            // SAFETY: `temp_c` is stack-allocated and sensor `0` is `NVML_TEMPERATURE_GPU`.
            let gpu_temp = if unsafe {
                (self.device_get_temperature)(handle, NVML_TEMPERATURE_GPU, &mut temp_c)
            } == 0
            {
                Some(temp_c as f32)
            } else {
                None
            };

            Some(NvmlGpuReading {
                name,
                gpu_util,
                vram_used,
                vram_total,
                gpu_temp,
            })
        }
    }

    struct NvmlGpuReading {
        name: Option<String>,
        gpu_util: Option<f32>,
        vram_used: Option<u64>,
        vram_total: Option<u64>,
        gpu_temp: Option<f32>,
    }

    static NVML_INSTANCE: OnceLock<Option<Mutex<NvmlLibrary>>> = OnceLock::new();

    fn query_nvml_gpu() -> Option<NvmlGpuReading> {
        let cell = NVML_INSTANCE.get_or_init(|| NvmlLibrary::try_load().map(Mutex::new));
        let mutex = cell.as_ref()?;
        let guard = mutex.lock().ok()?;
        guard.query_primary_gpu()
    }

    struct PdhQueryGuard(PDH_HQUERY);

    // SAFETY: Synchronized inside `PDH_SAMPLER` mutex.
    unsafe impl Send for PdhQueryGuard {}

    impl Drop for PdhQueryGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `self.0` was opened via `PdhOpenQueryW` and is closed once on drop.
                let _ = unsafe { PdhCloseQuery(self.0) };
            }
        }
    }

    struct WindowsPdhSampler {
        query: PdhQueryGuard,
        gpu_engine_counter: Option<PDH_HCOUNTER>,
        gpu_mem_counter: Option<PDH_HCOUNTER>,
        thermal_hp_counter: Option<PDH_HCOUNTER>,
        thermal_std_counter: Option<PDH_HCOUNTER>,
    }

    // SAFETY: `WindowsPdhSampler` is only accessed while holding `PDH_SAMPLER` mutex.
    unsafe impl Send for WindowsPdhSampler {}

    impl WindowsPdhSampler {
        fn try_new() -> Option<Self> {
            let mut raw_query = PDH_HQUERY::default();
            // SAFETY: Opening a live local PDH query with null data source.
            if unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut raw_query) } != 0
                || raw_query.is_invalid()
            {
                return None;
            }
            let query = PdhQueryGuard(raw_query);

            let add_counter = |path: &str| -> Option<PDH_HCOUNTER> {
                let wide = wide_nul(path);
                let mut counter = PDH_HCOUNTER::default();
                // SAFETY: `query.0` is open and `wide` is NUL-terminated UTF-16.
                let status = unsafe {
                    PdhAddEnglishCounterW(query.0, PCWSTR(wide.as_ptr()), 0, &mut counter)
                };
                (status == 0 && !counter.is_invalid()).then_some(counter)
            };

            let gpu_engine_counter = add_counter(r"\GPU Engine(*)\Utilization Percentage");
            let gpu_mem_counter = add_counter(r"\GPU Adapter Memory(*)\Dedicated Usage");
            let thermal_hp_counter =
                add_counter(r"\Thermal Zone Information(*)\High Precision Temperature");
            let thermal_std_counter = add_counter(r"\Thermal Zone Information(*)\Temperature");

            // Take an initial baseline collection so rate counters like GPU Engine Utilization
            // can return live percentages starting from the very first query after a brief delay.
            // SAFETY: `query.0` is a valid open PDH query handle.
            let _ = unsafe { PdhCollectQueryData(query.0) };
            if gpu_engine_counter.is_some() {
                std::thread::sleep(Duration::from_millis(80));
            }

            Some(Self {
                query,
                gpu_engine_counter,
                gpu_mem_counter,
                thermal_hp_counter,
                thermal_std_counter,
            })
        }

        fn read_counter_array(counter: PDH_HCOUNTER) -> Vec<(String, f64)> {
            let mut buf_size: u32 = 0;
            let mut item_count: u32 = 0;
            // SAFETY: Querying required buffer size with `None` buffer is the documented PDH pattern.
            let status = unsafe {
                PdhGetFormattedCounterArrayW(
                    counter,
                    PDH_FMT_DOUBLE,
                    &mut buf_size,
                    &mut item_count,
                    None,
                )
            };
            if status != PDH_MORE_DATA || buf_size == 0 || item_count == 0 {
                return Vec::new();
            }
            let buf_bytes = buf_size as usize;
            if buf_bytes > MAX_PDH_ARRAY_BUFFER_BYTES {
                return Vec::new();
            }

            let align = std::mem::align_of::<PDH_FMT_COUNTERVALUE_ITEM_W>().max(8);
            let words = buf_bytes.div_ceil(align);
            let mut backing = vec![0_u64; words * (align / 8).max(1)];
            let ptr = backing.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            let mut actual_buf_size = buf_size;
            let mut actual_count = 0_u32;

            // SAFETY: `backing` is at least `buf_size` bytes and properly aligned for `PDH_FMT_COUNTERVALUE_ITEM_W`.
            let status = unsafe {
                PdhGetFormattedCounterArrayW(
                    counter,
                    PDH_FMT_DOUBLE,
                    &mut actual_buf_size,
                    &mut actual_count,
                    Some(ptr),
                )
            };
            if status != 0 || actual_count == 0 {
                return Vec::new();
            }

            let max_items = buf_bytes / std::mem::size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>().max(1);
            let count = (actual_count as usize).min(max_items);
            // SAFETY: PDH initialized `count` elements in `backing` starting at `ptr`.
            let slice = unsafe { std::slice::from_raw_parts(ptr, count) };

            let mut out = Vec::with_capacity(count);
            for item in slice {
                if item.FmtValue.CStatus != PDH_CSTATUS_VALID_DATA
                    && item.FmtValue.CStatus != PDH_CSTATUS_NEW_DATA
                {
                    continue;
                }
                let name = if item.szName.is_null() {
                    String::new()
                } else {
                    // SAFETY: `item.szName` points into `backing` initialized by PDH as NUL-terminated UTF-16.
                    unsafe { item.szName.to_string() }.unwrap_or_default()
                };
                // SAFETY: Requested `PDH_FMT_DOUBLE` format and verified `CStatus` is valid.
                let val = unsafe { item.FmtValue.Anonymous.doubleValue };
                if val.is_finite() {
                    out.push((name, val));
                }
            }
            out
        }

        fn sample(&mut self) -> PdhReading {
            // SAFETY: `self.query.0` is open and synchronized under `PDH_SAMPLER`.
            if unsafe { PdhCollectQueryData(self.query.0) } != 0 {
                return PdhReading::default();
            }

            let gpu_util = self
                .gpu_engine_counter
                .and_then(|c| aggregate_pdh_gpu_engine_utilization(&Self::read_counter_array(c)));

            let gpu_vram_used = self.gpu_mem_counter.and_then(|c| {
                let items = Self::read_counter_array(c);
                items
                    .into_iter()
                    .filter(|(_, v)| v.is_finite() && *v >= 0.0)
                    .map(|(_, v)| v.round().clamp(0.0, u64::MAX as f64) as u64)
                    .max()
            });

            let mut system_temp_c = self.thermal_hp_counter.and_then(|c| {
                Self::read_counter_array(c)
                    .into_iter()
                    .filter_map(|(_, v)| parse_acpi_kelvin_to_celsius(v))
                    .reduce(f32::min)
            });
            if system_temp_c.is_none() {
                system_temp_c = self.thermal_std_counter.and_then(|c| {
                    Self::read_counter_array(c)
                        .into_iter()
                        .filter_map(|(_, v)| parse_acpi_kelvin_to_celsius(v))
                        .reduce(f32::min)
                });
            }

            PdhReading {
                gpu_util,
                gpu_vram_used,
                system_temp_c,
            }
        }
    }

    #[derive(Default)]
    struct PdhReading {
        gpu_util: Option<f32>,
        gpu_vram_used: Option<u64>,
        system_temp_c: Option<f32>,
    }

    static PDH_SAMPLER: Mutex<Option<Option<WindowsPdhSampler>>> = Mutex::new(None);
    static PRIMARY_DXGI_GPU: OnceLock<Option<(String, Option<u64>)>> = OnceLock::new();

    fn cached_primary_dxgi_gpu() -> Option<(String, Option<u64>)> {
        PRIMARY_DXGI_GPU
            .get_or_init(|| {
                query_system_gpus()
                    .ok()
                    .and_then(|gpus| gpus.into_iter().next())
                    .map(|g| (g.name, g.dedicated_vram_bytes))
            })
            .clone()
    }

    fn query_pdh_reading() -> PdhReading {
        let Ok(mut guard) = PDH_SAMPLER.lock() else {
            return PdhReading::default();
        };
        let slot = guard.get_or_insert_with(WindowsPdhSampler::try_new);
        match slot.as_mut() {
            Some(sampler) => sampler.sample(),
            None => PdhReading::default(),
        }
    }

    pub fn query_hardware_telemetry() -> HardwareTelemetrySample {
        let pdh = query_pdh_reading();

        let (system_temperature_celsius, system_temperature_unavailable_code, acpi_temp_source) =
            match pdh.system_temp_c {
                Some(c) => (
                    Detected::known(c),
                    None,
                    Some("windows_acpi_thermal_zone".to_owned()),
                ),
                None => (
                    Detected::unknown(
                        "System thermal zone sensor not exposed without elevated permissions.",
                    ),
                    Some(TelemetryUnavailableCode::SystemTemperatureUnavailable),
                    None,
                ),
            };

        if let Some(nvml) = query_nvml_gpu() {
            let (gpu_util, gpu_util_code) = match nvml.gpu_util {
                Some(u) => (Detected::known(u), None),
                None => (
                    Detected::unknown("NVML did not report GPU utilization."),
                    Some(TelemetryUnavailableCode::GpuTelemetryUnavailable),
                ),
            };
            let (vram_used, vram_total, vram_code) = match (nvml.vram_used, nvml.vram_total) {
                (Some(used), Some(total)) => (Detected::known(used), Detected::known(total), None),
                _ => (
                    Detected::unknown("NVML did not report VRAM usage."),
                    Detected::unknown("NVML did not report total VRAM."),
                    Some(TelemetryUnavailableCode::GpuTelemetryUnavailable),
                ),
            };
            let (gpu_temp, gpu_temp_code, temp_source) = match nvml.gpu_temp {
                Some(c) => (Detected::known(c), None, Some("nvml".to_owned())),
                None => (
                    Detected::unknown("NVML did not report GPU temperature."),
                    Some(TelemetryUnavailableCode::GpuTemperatureUnavailable),
                    acpi_temp_source,
                ),
            };
            return HardwareTelemetrySample {
                gpu_name: nvml.name,
                gpu_utilization_percent: gpu_util,
                gpu_utilization_unavailable_code: gpu_util_code,
                gpu_vram_used_bytes: vram_used,
                gpu_vram_total_bytes: vram_total,
                gpu_vram_unavailable_code: vram_code,
                gpu_temperature_celsius: gpu_temp,
                gpu_temperature_unavailable_code: gpu_temp_code,
                system_temperature_celsius,
                system_temperature_unavailable_code,
                gpu_source: Some("nvml".to_owned()),
                temperature_source: temp_source,
            };
        }

        let dxgi = cached_primary_dxgi_gpu();
        let gpu_name = dxgi.as_ref().map(|(name, _)| name.clone());
        let dxgi_vram_total = dxgi.and_then(|(_, total)| total);

        let (gpu_utilization_percent, gpu_utilization_unavailable_code) = match pdh.gpu_util {
            Some(u) => (Detected::known(u), None),
            None => (
                Detected::unknown(
                    "GPU utilization counter is not available on this adapter without driver telemetry.",
                ),
                Some(TelemetryUnavailableCode::GpuTelemetryUnavailable),
            ),
        };
        let (gpu_vram_used_bytes, gpu_vram_total_bytes, gpu_vram_unavailable_code) =
            match (pdh.gpu_vram_used, dxgi_vram_total) {
                (Some(used), Some(total)) => (Detected::known(used), Detected::known(total), None),
                (Some(used), None) => (
                    Detected::known(used),
                    Detected::unknown("Total dedicated VRAM size not reported by DXGI."),
                    None,
                ),
                _ => (
                    Detected::unknown(
                        "GPU dedicated memory counter is not available on this device.",
                    ),
                    dxgi_vram_total.map(Detected::known).unwrap_or_else(|| {
                        Detected::unknown("Total dedicated VRAM size not reported by DXGI.")
                    }),
                    Some(TelemetryUnavailableCode::GpuTelemetryUnavailable),
                ),
            };

        let gpu_source = if gpu_utilization_percent.is_known() || gpu_vram_used_bytes.is_known() {
            Some("windows_pdh".to_owned())
        } else {
            None
        };

        HardwareTelemetrySample {
            gpu_name,
            gpu_utilization_percent,
            gpu_utilization_unavailable_code,
            gpu_vram_used_bytes,
            gpu_vram_total_bytes,
            gpu_vram_unavailable_code,
            gpu_temperature_celsius: Detected::unknown(
                "GPU temperature is not available without NVIDIA NVML or elevated vendor telemetry.",
            ),
            gpu_temperature_unavailable_code: Some(
                TelemetryUnavailableCode::GpuTemperatureUnavailable,
            ),
            system_temperature_celsius,
            system_temperature_unavailable_code,
            gpu_source,
            temperature_source: acpi_temp_source,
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
                degraded: false,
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
                degraded: false,
            },
            PowerPlan {
                id: "11111111-2222-3333-4444-555555555555".to_owned(),
                name: "Máximo rendimiento".to_owned(),
                degraded: false,
            },
        ];
        assert_eq!(
            select_high_performance_plan_id(&custom_ultimate).as_deref(),
            Some("11111111-2222-3333-4444-555555555555")
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn powercfg_raw_output_decodes_without_replacement_characters() {
        let out = win32_impl::run_powercfg(&["/list"]).expect("run powercfg /list");
        assert!(
            !out.contains('\u{FFFD}'),
            "powercfg OEM output was corrupted into U+FFFD replacement chars: {out:?}"
        );
        assert!(
            !parse_powercfg_list(&out).is_empty(),
            "expected at least one power plan in powercfg /list output"
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn resolve_powercfg_path_uses_absolute_system32_binary() {
        let path = win32_impl::resolve_powercfg_path().expect("resolve System32 powercfg.exe");
        assert!(path.is_absolute());
        assert!(path.is_file());
        let lower = path.to_string_lossy().to_ascii_lowercase();
        assert!(
            lower.ends_with("\\system32\\powercfg.exe"),
            "unexpected powercfg path: {lower}"
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn decodes_cp850_oem_accented_power_plan_names() {
        // CP850: 0xA1 = 'í', 0xA0 = 'á'
        let raw_cp850 = b"GUID de plan de energ\xA1a: 11111111-2222-3333-4444-555555555555  (M\xA0ximo rendimiento)\r\n";
        let decoded = win32_impl::decode_windows_oem_bytes(raw_cp850, 850);
        assert!(decoded.contains("energía"), "decoded={decoded:?}");
        assert!(
            decoded.contains("Máximo rendimiento"),
            "decoded={decoded:?}"
        );

        let plans = parse_powercfg_list(&decoded);
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].name, "Máximo rendimiento");
        assert_eq!(
            select_high_performance_plan_id(&plans).as_deref(),
            Some("11111111-2222-3333-4444-555555555555")
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn command_timeout_kills_stalled_subprocess() {
        use std::time::{Duration, Instant};

        let ping = win32_impl::resolve_system32_dir()
            .expect("resolve System32")
            .join("ping.exe");
        let started = Instant::now();
        let err = win32_impl::run_command_with_timeout(
            &ping,
            &["-n", "10", "127.0.0.1"],
            Duration::from_millis(250),
        )
        .unwrap_err();
        let elapsed = started.elapsed();

        assert!(
            err.to_string().contains("timed out"),
            "expected timeout error, got: {err}"
        );
        assert!(
            elapsed < Duration::from_secs(3),
            "timeout took too long: {elapsed:?}"
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn decide_process_running_handles_open_errors_and_wait_results() {
        use windows::Win32::Foundation::{
            ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, STILL_ACTIVE, WAIT_ABANDONED, WAIT_EVENT,
            WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT,
        };

        assert!(
            !win32_impl::decide_process_running(0, Ok(WAIT_TIMEOUT)),
            "PID 0 must never be reported as running"
        );
        assert!(
            !win32_impl::decide_process_running(4, Err(ERROR_ACCESS_DENIED.to_hresult())),
            "ERROR_ACCESS_DENIED on an inaccessible system/PPL PID must be treated as not our engine"
        );
        assert!(
            !win32_impl::decide_process_running(1234, Err(ERROR_INVALID_PARAMETER.to_hresult())),
            "non-existent PID (ERROR_INVALID_PARAMETER) must return false"
        );
        assert!(
            win32_impl::decide_process_running(1234, Ok(WAIT_TIMEOUT)),
            "accessible process whose handle is not signaled (WAIT_TIMEOUT) is running"
        );
        assert!(
            !win32_impl::decide_process_running(1234, Ok(WAIT_OBJECT_0)),
            "signaled process handle (WAIT_OBJECT_0) is exited, regardless of exit code"
        );
        assert!(
            !win32_impl::decide_process_running(1234, Ok(WAIT_EVENT(STILL_ACTIVE.0 as u32))),
            "numeric STILL_ACTIVE (259) is not WAIT_TIMEOUT (258) and must return false"
        );
        assert!(
            !win32_impl::decide_process_running(1234, Ok(WAIT_FAILED)),
            "WAIT_FAILED must fail closed as false"
        );
        assert!(
            !win32_impl::decide_process_running(1234, Ok(WAIT_ABANDONED)),
            "WAIT_ABANDONED must fail closed as false"
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn check_process_running_rejects_exited_child_with_exit_code_259_and_verifies_identity() {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::{HANDLE, STILL_ACTIVE, WAIT_OBJECT_0};
        use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};

        let cmd = win32_impl::resolve_system32_dir()
            .expect("resolve System32")
            .join("cmd.exe");
        let mut child = std::process::Command::new(&cmd)
            .args(["/C", "exit 259"])
            .spawn()
            .expect("spawn cmd exiting with 259");
        let pid = child.id();

        // Wait deterministically for the child to exit while keeping `child` un-reaped
        // so `OpenProcess` still sees the exited process object with exit code 259.
        let child_handle = HANDLE(child.as_raw_handle());
        // SAFETY: `child_handle` is a valid process handle owned by `child`.
        let wait_status = unsafe { WaitForSingleObject(child_handle, 5_000) };
        assert_eq!(
            wait_status, WAIT_OBJECT_0,
            "cmd.exe /C exit 259 did not exit within timeout"
        );
        let mut exit_code = 0_u32;
        // SAFETY: `child_handle` is valid and `exit_code` is stack-allocated.
        unsafe { GetExitCodeProcess(child_handle, &mut exit_code) }.expect("read child exit code");
        assert_eq!(exit_code, STILL_ACTIVE.0 as u32);

        assert!(
            !win32_impl::check_process_running(pid),
            "exited process with exit code 259 (STILL_ACTIVE) must not be reported as running"
        );
        assert!(
            win32_impl::query_process_identity(pid).is_none(),
            "exited process with exit code 259 must not yield a live process identity"
        );
        let _ = child.wait();

        let self_pid = std::process::id();
        let identity =
            win32_impl::query_process_identity(self_pid).expect("current process identity");
        assert_eq!(identity.pid, self_pid);
        assert!(identity.created_at_100ns > 0);
        assert!(
            identity
                .image_name
                .as_deref()
                .is_some_and(|name| name.to_ascii_lowercase().ends_with(".exe")),
            "expected .exe image name, got {:?}",
            identity.image_name
        );

        // Even when a process IS accessible (e.g. SpeedIA running as Administrator),
        // journal identity (creation timestamp + executable image) decides liveness.
        let platform = WindowsPlatform::new();
        assert!(platform.is_matching_process_running(
            self_pid,
            Some(identity.created_at_100ns),
            identity.image_name.as_deref(),
        ));
        assert!(
            !platform.is_matching_process_running(
                self_pid,
                Some(identity.created_at_100ns.wrapping_sub(1)),
                identity.image_name.as_deref(),
            ),
            "accessible process with mismatched creation timestamp must be rejected"
        );
        assert!(
            !platform.is_matching_process_running(
                self_pid,
                Some(identity.created_at_100ns),
                Some("C:\\SpeedIA\\engines\\llama-server.exe"),
            ),
            "accessible process with mismatched image path must be rejected"
        );
        assert!(
            !platform.is_matching_process_running(
                4,
                Some(identity.created_at_100ns),
                Some("C:\\SpeedIA\\engines\\llama-server.exe"),
            ),
            "PID 4 must never match a recorded engine identity, regardless of process privileges"
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn map_win32_priority_class_distinguishes_below_normal_and_idle() {
        use windows::Win32::System::Threading::{
            ABOVE_NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS, HIGH_PRIORITY_CLASS,
            IDLE_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS,
        };

        assert_eq!(
            win32_impl::map_win32_priority_class(NORMAL_PRIORITY_CLASS.0).unwrap(),
            ProcessPriority::Normal
        );
        assert_eq!(
            win32_impl::map_win32_priority_class(ABOVE_NORMAL_PRIORITY_CLASS.0).unwrap(),
            ProcessPriority::AboveNormal
        );
        assert_eq!(
            win32_impl::map_win32_priority_class(HIGH_PRIORITY_CLASS.0).unwrap(),
            ProcessPriority::High
        );
        assert!(matches!(
            win32_impl::map_win32_priority_class(BELOW_NORMAL_PRIORITY_CLASS.0),
            Err(PlatformError::InvalidState(_))
        ));
        assert!(matches!(
            win32_impl::map_win32_priority_class(IDLE_PRIORITY_CLASS.0),
            Err(PlatformError::InvalidState(_))
        ));
        assert!(matches!(
            win32_impl::map_win32_priority_class(0x0000_0100),
            Err(PlatformError::InvalidState(_))
        ));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn dxgi_dedup_preserves_identical_gpus_by_luid_and_wmi_timeout_bounds_hang() {
        let mut seen = std::collections::HashSet::new();
        // Two identical GPUs share VendorId/DeviceId/Description but have distinct AdapterLuids.
        assert!(seen.insert(win32_impl::dxgi_adapter_dedup_key(0, 1001)));
        assert!(seen.insert(win32_impl::dxgi_adapter_dedup_key(0, 1002)));
        assert!(!seen.insert(win32_impl::dxgi_adapter_dedup_key(0, 1001)));

        let start = std::time::Instant::now();
        let err = win32_impl::run_with_timeout(std::time::Duration::from_millis(80), || {
            std::thread::sleep(std::time::Duration::from_secs(5));
            Ok(())
        })
        .expect_err("stalled WMI worker must time out");
        assert!(err.to_string().contains("timed out"));
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn ram_details_cache_does_not_cache_wmi_errors_or_timeouts() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let cache = win32_impl::RamDetailsCache::new();
        let attempts = AtomicUsize::new(0);

        // Attempt 1 fails (e.g., WMI timeout at startup): error must be returned, NOT cached.
        let first_err = cache
            .get_or_try_init(|| {
                attempts.fetch_add(1, Ordering::SeqCst);
                Err(PlatformError::CommandFailed(
                    "WMI hardware query timed out after 3000 ms".to_owned(),
                ))
            })
            .expect_err("transient WMI error should propagate");
        assert!(first_err.to_string().contains("timed out"));

        let expected = RamHardwareDetails {
            speed_mts: Some(4800),
            channels: Some(2),
            memory_type: Some("DDR5".to_owned()),
            module_count: Some(2),
        };

        // Attempt 2 succeeds: loader MUST run again and the Ok result gets cached.
        let second = cache
            .get_or_try_init(|| {
                attempts.fetch_add(1, Ordering::SeqCst);
                Ok(expected.clone())
            })
            .expect("retry after transient WMI error must succeed");
        assert_eq!(second, expected);
        assert_eq!(attempts.load(Ordering::SeqCst), 2);

        // Attempt 3 hits the cached Ok result without invoking loader again.
        let third = cache
            .get_or_try_init(|| {
                attempts.fetch_add(1, Ordering::SeqCst);
                Err(PlatformError::CommandFailed("should not run".to_owned()))
            })
            .expect("cached Ok details must be returned");
        assert_eq!(third, expected);
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn aggregate_pdh_gpu_engine_utilization_sums_same_engine_and_picks_peak_type() {
        let items = vec![
            (
                "pid_100_luid_0x00000000_0x00013527_phys_0_eng_0_engtype_3D".to_owned(),
                18.5,
            ),
            (
                "pid_200_luid_0x00000000_0x00013527_phys_0_eng_0_engtype_3D".to_owned(),
                12.3,
            ),
            (
                "pid_100_luid_0x00000000_0x00013527_phys_0_eng_1_engtype_Copy".to_owned(),
                5.0,
            ),
            ("invalid".to_owned(), f64::NAN),
        ];
        assert_eq!(aggregate_pdh_gpu_engine_utilization(&items), Some(30.8));
        assert_eq!(aggregate_pdh_gpu_engine_utilization(&[]), None);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_hardware_telemetry_returns_structured_detected_values_without_panic() {
        let sample = WindowsPlatform::new().hardware_telemetry();
        // Never fails or panics; every unavailable field carries a non-empty reason.
        if let Some(reason) = sample.gpu_temperature_celsius.reason() {
            assert!(!reason.is_empty());
        }
        if let Some(util) = sample.gpu_utilization_percent.as_option() {
            assert!((0.0..=100.0).contains(util));
        }
        if let Some(temp) = sample.system_temperature_celsius.as_option() {
            assert!((5.0..=99.5).contains(temp));
        }
    }
}
