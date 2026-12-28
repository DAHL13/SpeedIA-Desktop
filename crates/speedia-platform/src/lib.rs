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
pub use instance_lock::{
    InstanceLock, JournalFileLock, take_app_focus_signal, write_app_focus_signal,
};
pub use linux::LinuxPlatform;
pub use macos::MacOsPlatform;
pub use mock::{MockPlatform, MockPlatformCall};
pub use safety::{
    RecoveryReport, RestoreReport, RestoredActionSummary, SystemGuard, SystemSafetySnapshot,
    SystemTuningOutcome,
};
pub use traits::{Platform, PowerPlan, PowerSource, ProcessIdentity, ProcessPriority};
pub use windows::WindowsPlatform;

/// Reads bytes from a background pipe-reader channel with a strict upper bound on wait time so
/// a descendant process holding an inherited stdout/stderr fd can never stall the caller forever.
pub(crate) fn recv_pipe_bytes_with_timeout(
    rx: &std::sync::mpsc::Receiver<Vec<u8>>,
    timeout: std::time::Duration,
) -> Vec<u8> {
    rx.recv_timeout(timeout).unwrap_or_default()
}

/// Spawns a daemon thread that drains `reader` up to `max_bytes` and sends the buffer to the
/// returned channel.
pub(crate) fn spawn_bounded_pipe_reader<R: std::io::Read + Send + 'static>(
    reader: Option<R>,
    max_bytes: usize,
) -> std::sync::mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut out = Vec::new();
        if let Some(mut r) = reader {
            let mut chunk = [0_u8; 4096];
            loop {
                match r.read(&mut chunk) {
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
        }
        let _ = tx.send(out);
    });
    rx
}

#[cfg(unix)]
pub(crate) mod unix_proc {
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command, ExitStatus};
    use std::time::{Duration, Instant};

    /// Configures `cmd` to run in its own isolated process group (`setpgid(0, 0)`) and, on Linux,
    /// attaches `PR_SET_PDEATHSIG(SIGTERM)` with a parent-PID race check.
    pub(crate) fn configure_isolated_group(cmd: &mut Command) {
        #[cfg(target_os = "linux")]
        // SAFETY: `getpid` is async-signal-safe and takes no pointers.
        let parent_pid = unsafe { libc::getpid() };

        // SAFETY: Closure invokes only async-signal-safe syscalls between `fork` and `exec`.
        unsafe {
            cmd.pre_exec(move || {
                if libc::setpgid(0, 0) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                #[cfg(target_os = "linux")]
                {
                    if libc::prctl(
                        libc::PR_SET_PDEATHSIG,
                        libc::SIGTERM as libc::c_ulong,
                        0 as libc::c_ulong,
                        0 as libc::c_ulong,
                        0 as libc::c_ulong,
                    ) != 0
                    {
                        return Err(std::io::Error::last_os_error());
                    }
                    if libc::getppid() != parent_pid {
                        libc::_exit(1);
                    }
                }
                Ok(())
            });
        }
    }

    fn child_has_exited_nowait(pid: u32) -> std::io::Result<bool> {
        let raw_pid = i32::try_from(pid).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "child PID out of range")
        })?;
        loop {
            // SAFETY: `siginfo_t` is plain C data valid when zero-initialized.
            let mut siginfo: libc::siginfo_t = unsafe { std::mem::zeroed() };
            // SAFETY: `WNOWAIT` checks exit status while keeping the zombie PID/PGID reserved.
            let rc = unsafe {
                libc::waitid(
                    libc::P_PID,
                    raw_pid as libc::id_t,
                    &mut siginfo,
                    libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                )
            };
            if rc == 0 {
                return Ok(siginfo.si_signo != 0);
            }
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
    }

    /// Terminates an isolated child process group (`SIGTERM`, brief bounded wait, `SIGKILL`),
    /// stopping immediately on `ESRCH` or `EPERM`.
    pub(crate) fn terminate_process_group_bounded(pid: u32, grace: Duration) {
        let Ok(pgid) = i32::try_from(pid) else {
            return;
        };
        if pgid <= 1 {
            return;
        }
        // SAFETY: Targets only the isolated process group created by `setpgid(0, 0)`.
        if unsafe { libc::kill(-pgid, libc::SIGTERM) } != 0 {
            let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            if err == libc::ESRCH || err == libc::EPERM {
                return;
            }
        }
        let deadline = Instant::now() + grace;
        while Instant::now() < deadline {
            // SAFETY: Signal 0 probes whether any member remains in `-pgid`.
            if unsafe { libc::kill(-pgid, 0) } != 0 {
                let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
                if err == libc::ESRCH || err == libc::EPERM {
                    return;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        // SAFETY: Escalate to `SIGKILL` for stubborn descendants in the isolated group.
        let _ = unsafe { libc::kill(-pgid, libc::SIGKILL) };
    }

    /// Non-blocking poll that sends `SIGTERM` to the child's process group while the zombie PID/PGID
    /// is still reserved, reaps the leader so it does not keep `kill(-pgid, 0)` returning `0`, and
    /// escalates to `SIGKILL` only if non-leader descendants remain alive.
    pub(crate) fn poll_exit_and_cleanup_group(
        child: &mut Child,
        grace: Duration,
    ) -> std::io::Result<Option<ExitStatus>> {
        if !child_has_exited_nowait(child.id())? {
            return Ok(None);
        }
        let pid = child.id();
        if let Ok(pgid) = i32::try_from(pid)
            && pgid > 1
        {
            // SAFETY: Targets only the isolated process group reserved by the unreaped zombie.
            let _ = unsafe { libc::kill(-pgid, libc::SIGTERM) };
            let reaped = child.try_wait();
            // After reaping the leader, `kill(-pgid, 0)` returns ESRCH immediately when no
            // grandchildren remain, avoiding a mandatory grace sleep and spurious SIGKILL.
            // SAFETY: Signal 0 probes whether any non-leader member remains in `-pgid`.
            let has_members = unsafe { libc::kill(-pgid, 0) } == 0;
            if has_members {
                let deadline = Instant::now() + grace;
                let mut still_alive = true;
                while Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(10));
                    // SAFETY: Signal 0 probes remaining members in `-pgid`.
                    if unsafe { libc::kill(-pgid, 0) } != 0 {
                        let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
                        if err == libc::ESRCH || err == libc::EPERM {
                            still_alive = false;
                            break;
                        }
                    }
                }
                if still_alive {
                    // SAFETY: Escalate to `SIGKILL` for stubborn descendants.
                    let _ = unsafe { libc::kill(-pgid, libc::SIGKILL) };
                }
            }
            reaped
        } else {
            child.try_wait()
        }
    }

    /// Terminates the child's process group before killing and reaping the child itself.
    pub(crate) fn terminate_and_reap(child: &mut Child, grace: Duration) {
        terminate_process_group_bounded(child.id(), grace);
        let _ = child.kill();
        let _ = child.wait();
    }

    /// Runs a Unix helper command in an isolated process group with bounded stdout/stderr pipes
    /// and a strict wall-clock timeout.
    pub(crate) fn run_unix_command_with_timeout(
        program: &std::path::Path,
        args: &[&str],
        envs: &[(&str, &str)],
        timeout: Duration,
        max_output_bytes: usize,
    ) -> Result<(ExitStatus, String, String), crate::PlatformError> {
        use std::process::Stdio;
        const PIPE_JOIN_TIMEOUT: Duration = Duration::from_millis(250);
        const GROUP_KILL_GRACE: Duration = Duration::from_millis(100);

        let mut cmd = Command::new(program);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (k, v) in envs {
            cmd.env(k, v);
        }
        configure_isolated_group(&mut cmd);

        let mut child = cmd.spawn().map_err(|err| {
            crate::PlatformError::CommandFailed(format!(
                "failed to spawn '{}': {err}",
                program.display()
            ))
        })?;

        let stdout_rx = crate::spawn_bounded_pipe_reader(child.stdout.take(), max_output_bytes);
        let stderr_rx = crate::spawn_bounded_pipe_reader(child.stderr.take(), max_output_bytes);

        let start = Instant::now();
        let status = loop {
            match poll_exit_and_cleanup_group(&mut child, GROUP_KILL_GRACE) {
                Ok(Some(status)) => break status,
                Ok(None) => {
                    if start.elapsed() >= timeout {
                        terminate_and_reap(&mut child, GROUP_KILL_GRACE);
                        let _ = crate::recv_pipe_bytes_with_timeout(&stdout_rx, PIPE_JOIN_TIMEOUT);
                        let _ = crate::recv_pipe_bytes_with_timeout(&stderr_rx, PIPE_JOIN_TIMEOUT);
                        return Err(crate::PlatformError::CommandFailed(format!(
                            "'{}' {} timed out after {} ms",
                            program.display(),
                            args.join(" "),
                            timeout.as_millis()
                        )));
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(err) => {
                    terminate_and_reap(&mut child, GROUP_KILL_GRACE);
                    let _ = crate::recv_pipe_bytes_with_timeout(&stdout_rx, PIPE_JOIN_TIMEOUT);
                    let _ = crate::recv_pipe_bytes_with_timeout(&stderr_rx, PIPE_JOIN_TIMEOUT);
                    return Err(crate::PlatformError::CommandFailed(format!(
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
}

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

    #[test]
    fn bounded_pipe_reader_returns_data_and_times_out_when_stalled() {
        let cursor = std::io::Cursor::new(b"hello-pipe".to_vec());
        let rx = spawn_bounded_pipe_reader(Some(cursor), 1024);
        assert_eq!(
            recv_pipe_bytes_with_timeout(&rx, std::time::Duration::from_secs(2)),
            b"hello-pipe"
        );

        let (_tx, stalled_rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(1);
        let start = std::time::Instant::now();
        let empty = recv_pipe_bytes_with_timeout(&stalled_rx, std::time::Duration::from_millis(60));
        assert!(empty.is_empty());
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
    }
}
