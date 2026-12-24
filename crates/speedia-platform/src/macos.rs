//! macOS platform adapter (`pmset`, `system_profiler`, `sysctl`, `/bin/ps`, POSIX `setpriority`).
//!
//! SpeedIA runs without root (`sudo`) privileges on macOS:
//! - Power source detection (`pmset -g batt`), hardware RAM/GPU inspection (`system_profiler`),
//!   process liveness/identity, and non-realtime POSIX priority adjustment work unprivileged.
//! - Mutating macOS power modes (`pmset -a lowpowermode`) and reading `powermetrics` require root,
//!   so SpeedIA cleanly reports them as unsupported/unavailable rather than requesting `sudo`.

use std::collections::HashSet;

use serde_json::Value;
use speedia_core::hardware::{
    Detected, GpuKind, RamHardwareDetails, SystemGpuInfo, classify_gpu_kind,
};
use speedia_core::telemetry::{HardwareTelemetrySample, TelemetryUnavailableCode};

use crate::{Platform, PlatformError, PowerPlan, PowerSource, ProcessIdentity, ProcessPriority};

/// macOS platform adapter.
#[derive(Debug, Default, Clone, Copy)]
pub struct MacOsPlatform;

impl MacOsPlatform {
    /// Creates a new macOS platform adapter.
    pub fn new() -> Self {
        Self
    }
}

/// Parses `/usr/bin/pmset -g batt` output into [`PowerSource`].
pub fn parse_pmset_batt(output: &str) -> PowerSource {
    let lower = output.to_ascii_lowercase();
    if lower.contains("'ac power'") || lower.contains("ac power") {
        PowerSource::Ac
    } else if lower.contains("'battery power'") || lower.contains("battery power") {
        PowerSource::Battery
    } else {
        PowerSource::Unknown
    }
}

/// Parses human-readable macOS `system_profiler` memory sizes (e.g. `"16 GB"`, `"4,096 MB"`, `"1,5 GB"`).
pub fn parse_macos_size_string(raw: &str) -> Option<u64> {
    let parts: Vec<&str> = raw.split_whitespace().collect();
    if parts.len() < 2 {
        return None;
    }
    let num_token = parts[0];
    let normalized = if num_token.contains(',') && !num_token.contains('.') {
        if let Some((head, tail)) = num_token.rsplit_once(',') {
            if !tail.is_empty() && tail.len() <= 2 && tail.bytes().all(|b| b.is_ascii_digit()) {
                format!("{}.{tail}", head.replace(',', ""))
            } else {
                num_token.replace(',', "")
            }
        } else {
            num_token.to_owned()
        }
    } else {
        num_token.replace(',', "")
    };
    let num: f64 = normalized.parse().ok()?;
    if !num.is_finite() || num <= 0.0 {
        return None;
    }
    let multiplier: f64 = match parts[1].to_ascii_uppercase().as_str() {
        "TB" | "TIB" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        "GB" | "GIB" => 1024.0 * 1024.0 * 1024.0,
        "MB" | "MIB" => 1024.0 * 1024.0,
        "KB" | "KIB" => 1024.0,
        "B" | "BYTES" => 1.0,
        _ => return None,
    };
    Some((num * multiplier).round().clamp(0.0, u64::MAX as f64) as u64)
}

/// Single-flight cache for macOS GPU discovery that memorizes only successful (`Ok`) results (H5-10 / V-15).
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(crate) struct MacOsGpuCache {
    cached: std::sync::OnceLock<Vec<SystemGpuInfo>>,
    fetch_lock: std::sync::Mutex<()>,
}

impl MacOsGpuCache {
    #[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
    pub(crate) const fn new() -> Self {
        Self {
            cached: std::sync::OnceLock::new(),
            fetch_lock: std::sync::Mutex::new(()),
        }
    }

    #[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
    pub(crate) fn get_or_try_fetch<F>(&self, fetch: F) -> Result<Vec<SystemGpuInfo>, PlatformError>
    where
        F: FnOnce() -> Result<Vec<SystemGpuInfo>, PlatformError>,
    {
        if let Some(gpus) = self.cached.get() {
            return Ok(gpus.clone());
        }
        let _guard = self
            .fetch_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(gpus) = self.cached.get() {
            return Ok(gpus.clone());
        }
        let gpus = fetch()?;
        let _ = self.cached.set(gpus.clone());
        Ok(gpus)
    }
}

fn parse_macos_speed_mts(raw: &str) -> Option<u32> {
    let digits: String = raw
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(char::is_ascii_digit)
        .collect();
    let val = digits.parse::<u32>().ok()?;
    (val > 0).then_some(val)
}

/// Parses `system_profiler SPMemoryDataType -json` output for both Intel DIMM and Apple Silicon UMA.
pub fn parse_macos_memory_profiler_json(json_str: &str) -> RamHardwareDetails {
    let Ok(root) = serde_json::from_str::<Value>(json_str) else {
        return RamHardwareDetails::default();
    };
    let Some(items) = root.get("SPMemoryDataType").and_then(Value::as_array) else {
        return RamHardwareDetails::default();
    };

    let mut speeds: Vec<u32> = Vec::new();
    let mut mem_type: Option<String> = None;
    let mut populated_dimms: u8 = 0;

    for entry in items {
        // Apple Silicon reports top-level `dimm_type` (e.g. "LPDDR5") without `_items` slots.
        if let Some(t) = entry
            .get("dimm_type")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("empty"))
            && mem_type.is_none()
        {
            mem_type = Some(t.to_owned());
        }
        if let Some(s) = entry
            .get("dimm_speed")
            .and_then(Value::as_str)
            .and_then(parse_macos_speed_mts)
        {
            speeds.push(s);
        }

        // Intel Macs expose physical DIMM slots inside `_items`.
        if let Some(dimms) = entry.get("_items").and_then(Value::as_array) {
            for dimm in dimms {
                let size_str = dimm
                    .get("dimm_size")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim();
                if size_str.is_empty() || size_str.eq_ignore_ascii_case("empty") {
                    continue;
                }
                populated_dimms = populated_dimms.saturating_add(1);
                if let Some(t) = dimm
                    .get("dimm_type")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    && mem_type.is_none()
                {
                    mem_type = Some(t.to_owned());
                }
                if let Some(s) = dimm
                    .get("dimm_speed")
                    .and_then(Value::as_str)
                    .and_then(parse_macos_speed_mts)
                {
                    speeds.push(s);
                }
            }
        }
    }

    let speed_mts = speeds.into_iter().min();
    let module_count = (populated_dimms > 0).then_some(populated_dimms);
    let is_lpddr = mem_type
        .as_deref()
        .is_some_and(|t| t.to_ascii_uppercase().starts_with("LPDDR"));
    let channels = match module_count {
        Some(1) if !is_lpddr => Some(1),
        Some(2) if !is_lpddr => Some(2),
        _ => None,
    };

    RamHardwareDetails {
        speed_mts,
        channels,
        memory_type: mem_type,
        module_count,
    }
}

fn parse_macos_hex_id(raw: Option<&str>) -> Option<u32> {
    let trimmed = raw?.trim();
    let hex = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    u32::from_str_radix(hex, 16).ok()
}

fn map_macos_vendor(raw_vendor: Option<&str>, model_name: &str) -> (Option<String>, Option<u32>) {
    let combined =
        format!("{} {}", raw_vendor.unwrap_or_default(), model_name).to_ascii_lowercase();
    if combined.contains("apple") {
        (Some("Apple".to_owned()), Some(0x106B))
    } else if combined.contains("amd") || combined.contains("ati") || combined.contains("radeon") {
        (Some("AMD".to_owned()), Some(0x1002))
    } else if combined.contains("intel") {
        (Some("Intel".to_owned()), Some(0x8086))
    } else if combined.contains("nvidia") || combined.contains("geforce") {
        (Some("NVIDIA".to_owned()), Some(0x10DE))
    } else {
        (
            raw_vendor
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty()),
            None,
        )
    }
}

/// Parses `system_profiler SPDisplaysDataType -json` output into normalized [`SystemGpuInfo`] entries.
pub fn parse_macos_displays_profiler_json(
    json_str: &str,
    total_ram_bytes: Option<u64>,
) -> Vec<SystemGpuInfo> {
    let Ok(root) = serde_json::from_str::<Value>(json_str) else {
        return Vec::new();
    };
    let Some(items) = root.get("SPDisplaysDataType").and_then(Value::as_array) else {
        return Vec::new();
    };

    let mut gpus = Vec::new();
    let mut seen_slots = HashSet::new();

    for entry in items {
        let name = entry
            .get("sppci_model")
            .or_else(|| entry.get("_name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let Some(name) = name else {
            continue;
        };

        let slot = entry
            .get("sppci_slot")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let bus = entry
            .get("sppci_bus")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_ascii_lowercase();
        // Deduplicate only by explicit (bus, slot) so dual identical GPUs are preserved (H5-10 / H3-10).
        if let Some(slot_id) = slot {
            let key = format!("{bus}|{slot_id}");
            if !seen_slots.insert(key) {
                continue;
            }
        }

        let raw_vendor = entry.get("spdisplays_vendor").and_then(Value::as_str);
        let (vendor, vendor_id) = map_macos_vendor(raw_vendor, &name);
        let device_id =
            parse_macos_hex_id(entry.get("spdisplays_device-id").and_then(Value::as_str));

        let dedicated_vram_bytes = entry
            .get("spdisplays_vram")
            .and_then(Value::as_str)
            .and_then(parse_macos_size_string);
        let shared_vram_explicit = entry
            .get("spdisplays_vram_shared")
            .and_then(Value::as_str)
            .and_then(parse_macos_size_string);

        let is_apple_silicon = vendor.as_deref() == Some("Apple")
            && (bus.contains("builtin") || dedicated_vram_bytes.is_none());

        let (kind, shared_memory_bytes) = if is_apple_silicon {
            (
                GpuKind::Integrated,
                shared_vram_explicit.or(total_ram_bytes),
            )
        } else {
            let shared = shared_vram_explicit;
            let k = classify_gpu_kind(&name, vendor_id, dedicated_vram_bytes, shared);
            (k, shared)
        };

        gpus.push(SystemGpuInfo {
            name,
            vendor,
            vendor_id,
            device_id,
            kind,
            dedicated_vram_bytes,
            shared_memory_bytes,
        });
    }

    gpus
}

/// Computes a deterministic 64-bit FNV-1a fingerprint from a process start timestamp string.
fn fnv1a_u64(text: &str) -> u64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = OFFSET_BASIS;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}

/// Returns `true` when `/bin/ps -ww -o stat=` output represents a live non-zombie process.
pub fn is_macos_ps_stat_alive(stat_output: &str) -> bool {
    let Some(token) = stat_output
        .lines()
        .find(|l| !l.trim().is_empty())
        .and_then(|l| l.split_whitespace().next())
    else {
        return false;
    };
    !token.starts_with('Z') && !token.starts_with('z')
}

/// Parses `/bin/ps -ww -o stat=,lstart=,comm= -p <pid>` output (run under `LC_ALL=C` and `TZ=UTC`)
/// into [`ProcessIdentity`], discarding zombie (`Z`) processes and preserving consecutive spaces
/// in executable paths (H5-09).
pub fn parse_macos_ps_identity(output: &str, pid: u32) -> Option<ProcessIdentity> {
    let line = output.lines().find(|l| !l.trim().is_empty())?.trim_end();
    let mut cursor = 0_usize;
    let mut tokens: Vec<&str> = Vec::with_capacity(6);
    for _ in 0..6 {
        let rest = line.get(cursor..)?;
        let ws_len = rest
            .char_indices()
            .find(|(_, c)| !c.is_whitespace())
            .map(|(idx, _)| idx)?;
        let tok_start = cursor + ws_len;
        let tok_rest = line.get(tok_start..)?;
        let tok_len = tok_rest
            .char_indices()
            .find(|(_, c)| c.is_whitespace())
            .map(|(idx, _)| idx)
            .unwrap_or(tok_rest.len());
        let tok_end = tok_start + tok_len;
        tokens.push(line.get(tok_start..tok_end)?);
        cursor = tok_end;
    }
    let stat = tokens[0];
    if stat.starts_with('Z') || stat.starts_with('z') {
        return None;
    }
    let lstart_norm = tokens[1..6].join(" ");
    let comm_raw = line.get(cursor..).unwrap_or("").trim_start();
    let image_name = (!comm_raw.is_empty()).then(|| comm_raw.to_owned());
    Some(ProcessIdentity {
        pid,
        created_at_100ns: fnv1a_u64(&lstart_norm),
        image_name,
    })
}

/// Builds a non-root macOS [`HardwareTelemetrySample`].
///
/// macOS GPU utilization and thermal telemetry (`powermetrics`) require root privileges, which
/// SpeedIA never requests; unavailable sensors are reported explicitly as `Detected::Unknown`.
pub fn build_macos_hardware_telemetry(gpu_name: Option<String>) -> HardwareTelemetrySample {
    HardwareTelemetrySample {
        gpu_name,
        gpu_utilization_percent: Detected::unknown(
            "macOS GPU utilization requires privileged powermetrics; SpeedIA runs without root.",
        ),
        gpu_utilization_unavailable_code: Some(TelemetryUnavailableCode::GpuTelemetryUnavailable),
        gpu_vram_used_bytes: Detected::unknown(
            "macOS GPU memory usage telemetry is not exposed without elevated permissions.",
        ),
        gpu_vram_total_bytes: Detected::unknown(
            "macOS live VRAM usage telemetry is not exposed without elevated permissions.",
        ),
        gpu_vram_unavailable_code: Some(TelemetryUnavailableCode::GpuTelemetryUnavailable),
        gpu_temperature_celsius: Detected::unknown(
            "macOS GPU temperature sensors are not exposed without elevated permissions.",
        ),
        gpu_temperature_unavailable_code: Some(TelemetryUnavailableCode::GpuTemperatureUnavailable),
        system_temperature_celsius: Detected::unknown(
            "macOS thermal sensors are not exposed without elevated permissions.",
        ),
        system_temperature_unavailable_code: Some(
            TelemetryUnavailableCode::SystemTemperatureUnavailable,
        ),
        gpu_source: None,
        temperature_source: None,
    }
}

impl Platform for MacOsPlatform {
    fn name(&self) -> &'static str {
        "macos"
    }

    fn is_supported(&self) -> bool {
        true
    }

    fn supports_tray(&self) -> bool {
        true
    }

    fn power_source(&self) -> Result<PowerSource, PlatformError> {
        #[cfg(target_os = "macos")]
        {
            macos_impl::query_power_source()
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err(PlatformError::Unsupported {
                platform: self.name(),
                operation: "power_source",
            })
        }
    }

    fn active_power_plan(&self) -> Result<PowerPlan, PlatformError> {
        // Switching macOS power modes (`pmset -a lowpowermode`) requires root (`sudo`).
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

    fn can_elevate_process_priority(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            // SAFETY: `geteuid` takes no arguments and cannot fail.
            unsafe { libc::geteuid() == 0 }
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    fn set_process_priority(
        &self,
        pid: u32,
        priority: ProcessPriority,
    ) -> Result<(), PlatformError> {
        #[cfg(target_os = "macos")]
        {
            macos_impl::apply_process_priority(pid, priority)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (pid, priority);
            Err(PlatformError::Unsupported {
                platform: self.name(),
                operation: "set_process_priority",
            })
        }
    }

    fn process_priority(&self, pid: u32) -> Result<ProcessPriority, PlatformError> {
        #[cfg(target_os = "macos")]
        {
            macos_impl::query_process_priority(pid)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = pid;
            Err(PlatformError::Unsupported {
                platform: self.name(),
                operation: "process_priority",
            })
        }
    }

    fn is_process_running(&self, pid: u32) -> bool {
        #[cfg(target_os = "macos")]
        {
            macos_impl::check_process_running(pid)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = pid;
            false
        }
    }

    fn process_identity(&self, pid: u32) -> Option<ProcessIdentity> {
        #[cfg(target_os = "macos")]
        {
            macos_impl::query_process_identity(pid)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = pid;
            None
        }
    }

    fn ram_hardware_details(&self) -> Result<RamHardwareDetails, PlatformError> {
        #[cfg(target_os = "macos")]
        {
            macos_impl::query_ram_hardware_details()
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err(PlatformError::Unsupported {
                platform: self.name(),
                operation: "ram_hardware_details",
            })
        }
    }

    fn system_gpus(&self) -> Result<Vec<SystemGpuInfo>, PlatformError> {
        #[cfg(target_os = "macos")]
        {
            macos_impl::query_system_gpus()
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err(PlatformError::Unsupported {
                platform: self.name(),
                operation: "system_gpus",
            })
        }
    }

    fn hardware_telemetry(&self) -> HardwareTelemetrySample {
        #[cfg(target_os = "macos")]
        {
            macos_impl::query_hardware_telemetry()
        }
        #[cfg(not(target_os = "macos"))]
        {
            HardwareTelemetrySample::all_unavailable(
                "macOS telemetry sensors are only available on macOS hosts.",
                TelemetryUnavailableCode::PlatformUnsupported,
            )
        }
    }
}

#[cfg(target_os = "macos")]
mod macos_impl {
    use std::path::Path;
    use std::process::{Command, ExitStatus, Stdio};
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::linux::{priority_to_unix_nice, unix_nice_to_priority};

    const CMD_TIMEOUT: Duration = Duration::from_secs(5);
    const MAX_CMD_OUTPUT_BYTES: usize = 512 * 1024;
    const PIPE_JOIN_TIMEOUT: Duration = Duration::from_millis(250);
    const GROUP_KILL_GRACE: Duration = Duration::from_millis(100);

    static RAM_CACHE: OnceLock<RamHardwareDetails> = OnceLock::new();
    static GPU_CACHE: MacOsGpuCache = MacOsGpuCache::new();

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

    pub fn query_power_source() -> Result<PowerSource, PlatformError> {
        let (status, stdout, stderr) = run_command_with_timeout(
            Path::new("/usr/bin/pmset"),
            &["-g", "batt"],
            &[("LC_ALL", "C")],
            CMD_TIMEOUT,
        )?;
        if !status.success() {
            return Err(PlatformError::CommandFailed(format!(
                "pmset -g batt failed ({status}): {}",
                stderr.trim()
            )));
        }
        Ok(parse_pmset_batt(&stdout))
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
        // SAFETY: `setpriority(PRIO_PROCESS, pid, nice)` is a standard POSIX syscall.
        let rc = unsafe { libc::setpriority(libc::PRIO_PROCESS, pid as libc::id_t, nice) };
        if rc != 0 {
            let err = std::io::Error::last_os_error();
            let raw = err.raw_os_error().unwrap_or(0);
            if nice < 0 && (raw == libc::EACCES || raw == libc::EPERM) {
                return Err(PlatformError::Unsupported {
                    platform: "macos",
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
        // SAFETY: `__error()` returns the thread-local `errno` pointer on macOS/Darwin.
        unsafe {
            *libc::__error() = 0;
        }
        // SAFETY: `getpriority(PRIO_PROCESS, pid)` is a standard POSIX syscall.
        let nice = unsafe { libc::getpriority(libc::PRIO_PROCESS, pid as libc::id_t) };
        // SAFETY: Reading thread-local `errno` immediately after `getpriority`.
        let errno_val = unsafe { *libc::__error() };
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
        // SAFETY: `kill(pid, 0)` checks process existence without delivering a signal.
        let rc = unsafe { libc::kill(raw_pid, 0) };
        let errno_val = if rc == 0 {
            0
        } else {
            std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
        };
        if !crate::linux::unix_kill_zero_indicates_owned_process(rc, errno_val) {
            return false;
        }
        let pid_str = pid.to_string();
        let Ok((status, stdout, _)) = run_command_with_timeout(
            Path::new("/bin/ps"),
            &["-ww", "-o", "stat=", "-p", &pid_str],
            &[("LC_ALL", "C")],
            Duration::from_secs(3),
        ) else {
            return false;
        };
        status.success() && is_macos_ps_stat_alive(&stdout)
    }

    pub fn query_process_identity(pid: u32) -> Option<ProcessIdentity> {
        if !check_process_running(pid) {
            return None;
        }
        let pid_str = pid.to_string();
        let (status, stdout, _) = run_command_with_timeout(
            Path::new("/bin/ps"),
            &["-ww", "-o", "stat=,lstart=,comm=", "-p", &pid_str],
            &[("LC_ALL", "C"), ("TZ", "UTC")],
            Duration::from_secs(3),
        )
        .ok()?;
        if !status.success() {
            return None;
        }
        parse_macos_ps_identity(&stdout, pid)
    }

    fn query_total_ram_bytes() -> Option<u64> {
        let (status, stdout, _) = run_command_with_timeout(
            Path::new("/usr/sbin/sysctl"),
            &["-n", "hw.memsize"],
            &[],
            Duration::from_secs(3),
        )
        .ok()?;
        if !status.success() {
            return None;
        }
        stdout.trim().parse::<u64>().ok().filter(|&v| v > 0)
    }

    pub fn query_ram_hardware_details() -> Result<RamHardwareDetails, PlatformError> {
        if let Some(cached) = RAM_CACHE.get() {
            return Ok(cached.clone());
        }
        let (status, stdout, stderr) = run_command_with_timeout(
            Path::new("/usr/sbin/system_profiler"),
            &["SPMemoryDataType", "-json"],
            &[("LC_ALL", "C")],
            CMD_TIMEOUT,
        )?;
        if !status.success() {
            return Err(PlatformError::CommandFailed(format!(
                "system_profiler SPMemoryDataType failed ({status}): {}",
                stderr.trim()
            )));
        }
        let details = parse_macos_memory_profiler_json(&stdout);
        let _ = RAM_CACHE.set(details.clone());
        Ok(details)
    }

    pub fn query_system_gpus() -> Result<Vec<SystemGpuInfo>, PlatformError> {
        GPU_CACHE.get_or_try_fetch(|| {
            let (status, stdout, stderr) = run_command_with_timeout(
                Path::new("/usr/sbin/system_profiler"),
                &["SPDisplaysDataType", "-json"],
                &[("LC_ALL", "C")],
                CMD_TIMEOUT,
            )?;
            if !status.success() {
                return Err(PlatformError::CommandFailed(format!(
                    "system_profiler SPDisplaysDataType failed ({status}): {}",
                    stderr.trim()
                )));
            }
            let total_ram = query_total_ram_bytes();
            Ok(parse_macos_displays_profiler_json(&stdout, total_ram))
        })
    }

    pub fn query_hardware_telemetry() -> HardwareTelemetrySample {
        // Never cache `None` permanently if an initial `system_profiler` call fails transiently (H5-10).
        let gpu_name = query_system_gpus()
            .ok()
            .and_then(|gpus| gpus.into_iter().next())
            .map(|g| g.name);
        build_macos_hardware_telemetry(gpu_name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pmset_battery_and_ac_output() {
        let ac = "Now drawing from 'AC Power'\n -InternalBattery-0 (id=1234567)\t100%; charged; 0:00 remaining present: true\n";
        assert_eq!(parse_pmset_batt(ac), PowerSource::Ac);

        let batt = "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=1234567)\t84%; discharging; 5:22 remaining present: true\n";
        assert_eq!(parse_pmset_batt(batt), PowerSource::Battery);

        assert_eq!(parse_pmset_batt(""), PowerSource::Unknown);
    }

    #[test]
    fn parses_macos_memory_profiler_for_apple_silicon_and_intel() {
        let apple_silicon = r#"{
            "SPMemoryDataType": [
                {
                    "SPMemoryDataType": "24 GB",
                    "dimm_manufacturer": "Apple",
                    "dimm_type": "LPDDR5"
                }
            ]
        }"#;
        let as_ram = parse_macos_memory_profiler_json(apple_silicon);
        assert_eq!(as_ram.memory_type.as_deref(), Some("LPDDR5"));
        assert_eq!(as_ram.module_count, None);
        assert_eq!(as_ram.channels, None);

        let intel_mac = r#"{
            "SPMemoryDataType": [
                {
                    "_items": [
                        {
                            "_name": "BANK 0/ChannelA-DIMM0",
                            "dimm_size": "8 GB",
                            "dimm_speed": "2667 MHz",
                            "dimm_type": "DDR4"
                        },
                        {
                            "_name": "BANK 2/ChannelB-DIMM0",
                            "dimm_size": "8 GB",
                            "dimm_speed": "2667 MHz",
                            "dimm_type": "DDR4"
                        }
                    ]
                }
            ]
        }"#;
        let intel_ram = parse_macos_memory_profiler_json(intel_mac);
        assert_eq!(intel_ram.memory_type.as_deref(), Some("DDR4"));
        assert_eq!(intel_ram.speed_mts, Some(2667));
        assert_eq!(intel_ram.module_count, Some(2));
        assert_eq!(intel_ram.channels, Some(2));
    }

    #[test]
    fn parses_macos_displays_profiler_for_apple_silicon_and_discrete_gpu() {
        let apple_silicon = r#"{
            "SPDisplaysDataType": [
                {
                    "_name": "Apple M3 Pro",
                    "sppci_model": "Apple M3 Pro",
                    "sppci_bus": "spdisplays_builtin",
                    "spdisplays_vendor": "sppci_vendor_Apple",
                    "sppci_cores": "18"
                }
            ]
        }"#;
        let total_ram = 36_u64 * 1024 * 1024 * 1024;
        let as_gpus = parse_macos_displays_profiler_json(apple_silicon, Some(total_ram));
        assert_eq!(as_gpus.len(), 1);
        assert_eq!(as_gpus[0].name, "Apple M3 Pro");
        assert_eq!(as_gpus[0].vendor.as_deref(), Some("Apple"));
        assert_eq!(as_gpus[0].kind, GpuKind::Integrated);
        assert_eq!(as_gpus[0].shared_memory_bytes, Some(total_ram));

        let intel_dgpu = r#"{
            "SPDisplaysDataType": [
                {
                    "sppci_model": "AMD Radeon Pro 5500M",
                    "sppci_bus": "spdisplays_pcie_device",
                    "spdisplays_vendor": "AMD (0x1002)",
                    "spdisplays_device-id": "0x7340",
                    "spdisplays_vram": "8 GB"
                }
            ]
        }"#;
        let dgpus = parse_macos_displays_profiler_json(intel_dgpu, Some(16 * 1024 * 1024 * 1024));
        assert_eq!(dgpus.len(), 1);
        assert_eq!(dgpus[0].vendor.as_deref(), Some("AMD"));
        assert_eq!(dgpus[0].kind, GpuKind::Dedicated);
        assert_eq!(dgpus[0].dedicated_vram_bytes, Some(8 * 1024 * 1024 * 1024));
    }

    #[test]
    fn parses_macos_ps_identity_deterministically() {
        let out =
            "S+   Mon Dec 21 10:15:32 2026 /Applications/SpeedIA.app/Contents/MacOS/llama-server\n";
        let id = parse_macos_ps_identity(out, 777).expect("parse ps identity");
        assert_eq!(id.pid, 777);
        assert_ne!(id.created_at_100ns, 0);
        assert_eq!(
            id.image_name.as_deref(),
            Some("/Applications/SpeedIA.app/Contents/MacOS/llama-server")
        );

        let id2 = parse_macos_ps_identity(
            "S Mon Dec 21 10:15:33 2026 /Applications/SpeedIA.app/Contents/MacOS/llama-server\n",
            777,
        )
        .expect("parse second timestamp");
        assert_ne!(
            id.created_at_100ns, id2.created_at_100ns,
            "different start times must yield distinct identity fingerprints"
        );

        // Preserve consecutive spaces in executable path.
        let spaced = "R  Mon Dec 21 10:15:32 2026 /Applications/My  App/llama-server\n";
        let id_spaced = parse_macos_ps_identity(spaced, 778).expect("parse spaced path");
        assert_eq!(
            id_spaced.image_name.as_deref(),
            Some("/Applications/My  App/llama-server")
        );

        // Exclude zombie processes.
        assert_eq!(
            parse_macos_ps_identity(
                "Z+ Mon Dec 21 10:15:32 2026 /Applications/SpeedIA.app/Contents/MacOS/llama-server\n",
                779
            ),
            None
        );
        assert!(!is_macos_ps_stat_alive("Z+\n"));
        assert!(!is_macos_ps_stat_alive("Z\n"));
        assert!(!is_macos_ps_stat_alive("\n"));
        assert!(is_macos_ps_stat_alive("S+\n"));
    }

    #[test]
    fn macos_telemetry_explicitly_reports_unavailable_without_sudo() {
        let sample = build_macos_hardware_telemetry(Some("Apple M3 Pro".to_owned()));
        assert_eq!(sample.gpu_name.as_deref(), Some("Apple M3 Pro"));
        assert!(!sample.gpu_utilization_percent.is_known());
        assert_eq!(
            sample.gpu_utilization_unavailable_code,
            Some(TelemetryUnavailableCode::GpuTelemetryUnavailable)
        );
        assert_eq!(
            sample.system_temperature_unavailable_code,
            Some(TelemetryUnavailableCode::SystemTemperatureUnavailable)
        );
    }

    #[test]
    fn macos_preserves_dual_identical_gpus_parses_decimal_comma_and_caches_only_ok() {
        let dual_gpu = r#"{
            "SPDisplaysDataType": [
                {
                    "sppci_model": "AMD Radeon Pro W6800X",
                    "sppci_bus": "spdisplays_pcie_device",
                    "sppci_slot": "Slot-1",
                    "spdisplays_vendor": "AMD (0x1002)",
                    "spdisplays_vram": "32 GB"
                },
                {
                    "sppci_model": "AMD Radeon Pro W6800X",
                    "sppci_bus": "spdisplays_pcie_device",
                    "sppci_slot": "Slot-2",
                    "spdisplays_vendor": "AMD (0x1002)",
                    "spdisplays_vram": "32 GB"
                }
            ]
        }"#;
        let gpus = parse_macos_displays_profiler_json(dual_gpu, None);
        assert_eq!(
            gpus.len(),
            2,
            "identical GPUs in different slots must be kept"
        );

        assert_eq!(
            parse_macos_size_string("1,5 GB"),
            Some((1.5_f64 * 1024.0 * 1024.0 * 1024.0).round() as u64)
        );
        assert_eq!(
            parse_macos_size_string("4,096 MB"),
            Some(4096_u64 * 1024 * 1024)
        );

        let cache = MacOsGpuCache::new();
        let err_res =
            cache.get_or_try_fetch(|| Err(PlatformError::CommandFailed("boom".to_owned())));
        assert!(err_res.is_err());

        let mut calls = 0_usize;
        let first_ok = cache
            .get_or_try_fetch(|| {
                calls += 1;
                Ok(gpus.clone())
            })
            .expect("retry after error must succeed");
        let second_ok = cache
            .get_or_try_fetch(|| {
                calls += 1;
                Ok(Vec::new())
            })
            .expect("cached ok");
        assert_eq!(first_ok.len(), 2);
        assert_eq!(second_ok.len(), 2);
        assert_eq!(
            calls, 1,
            "cache must memorize Ok result without re-running fetch"
        );
    }
}
