//! Windows Job Object guard ensuring child engine processes die if SpeedIA exits or crashes.

use std::process::{Child, Command};

use crate::EngineError;

/// Owns an OS process containment guard (Windows Job Object with `KILL_ON_JOB_CLOSE`).
///
/// Dropping this guard closes the underlying Job Object handle, terminating all assigned
/// child processes immediately on Windows.
#[derive(Debug)]
pub struct ProcessJobGuard {
    #[cfg(target_os = "windows")]
    #[allow(dead_code)]
    handle: win32::SendHandle,
}

impl ProcessJobGuard {
    /// Spawns `cmd` and atomically assigns it to a `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`
    /// Job Object before the child executes its first instruction (`CREATE_SUSPENDED` ->
    /// `AssignProcessToJobObject` -> `ResumeThread` on Windows).
    pub fn spawn_attached(cmd: &mut Command) -> Result<(Child, Self), EngineError> {
        #[cfg(target_os = "windows")]
        {
            win32::spawn_suspended_and_attach(cmd)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let child = cmd
                .spawn()
                .map_err(|err| EngineError::Runtime(format!("failed to spawn child: {err}")))?;
            Ok((child, Self {}))
        }
    }

    /// Creates a Job Object configured with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` and
    /// assigns `child` to it.
    pub fn attach(child: &Child) -> Result<Self, EngineError> {
        #[cfg(target_os = "windows")]
        {
            let handle = win32::attach_kill_on_close_job(child)?;
            Ok(Self { handle })
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = child;
            Ok(Self {})
        }
    }
}

#[cfg(not(target_os = "windows"))]
impl Drop for ProcessJobGuard {
    fn drop(&mut self) {}
}

#[cfg(target_os = "windows")]
mod win32 {
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;

    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    use windows::Win32::System::Threading::{
        CREATE_NO_WINDOW, CREATE_SUSPENDED, OpenThread, ResumeThread, THREAD_SUSPEND_RESUME,
    };

    use super::*;

    const THREAD_ENTRY_SIZE: u32 = {
        let size = std::mem::size_of::<THREADENTRY32>();
        assert!(size <= u32::MAX as usize);
        size as u32
    };

    const JOB_LIMIT_INFO_SIZE: u32 = {
        let size = std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>();
        assert!(size <= u32::MAX as usize);
        size as u32
    };

    #[derive(Debug)]
    pub(super) struct SendHandle(HANDLE);

    // SAFETY: Win32 Job Object handles are kernel handles safe to transfer across threads and
    // close from any thread via `CloseHandle`.
    unsafe impl Send for SendHandle {}
    unsafe impl Sync for SendHandle {}

    impl Drop for SendHandle {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `self.0` was returned by a Win32 API and has not been closed yet.
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    pub(super) fn spawn_suspended_and_attach(
        cmd: &mut Command,
    ) -> Result<(Child, ProcessJobGuard), EngineError> {
        cmd.creation_flags(CREATE_NO_WINDOW.0 | CREATE_SUSPENDED.0);
        let mut child = cmd
            .spawn()
            .map_err(|err| EngineError::Runtime(format!("failed to spawn child process: {err}")))?;

        let handle = match attach_kill_on_close_job(&child) {
            Ok(h) => h,
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(err);
            }
        };

        if let Err(err) = resume_process_threads(child.id()) {
            let _ = child.kill();
            let _ = child.wait();
            drop(handle);
            return Err(err);
        }

        Ok((child, ProcessJobGuard { handle }))
    }

    fn resume_process_threads(pid: u32) -> Result<(), EngineError> {
        // SAFETY: `CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0)` enumerates system threads cleanly.
        let snapshot =
            unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) }.map_err(|err| {
                EngineError::Runtime(format!("CreateToolhelp32Snapshot failed: {err}"))
            })?;
        let snapshot = SendHandle(snapshot);

        let mut entry = THREADENTRY32 {
            dwSize: THREAD_ENTRY_SIZE,
            ..Default::default()
        };

        let mut resumed = 0_usize;
        // SAFETY: `entry.dwSize` is initialized to `size_of::<THREADENTRY32>()`.
        if unsafe { Thread32First(snapshot.0, &mut entry) }.is_ok() {
            loop {
                if entry.th32OwnerProcessID == pid {
                    // SAFETY: Opening the suspended child's thread with `THREAD_SUSPEND_RESUME`.
                    let thread_handle =
                        unsafe { OpenThread(THREAD_SUSPEND_RESUME, false, entry.th32ThreadID) }
                            .map_err(|err| {
                                EngineError::Runtime(format!(
                                    "OpenThread(TID {}) failed: {err}",
                                    entry.th32ThreadID
                                ))
                            })?;
                    let thread_handle = SendHandle(thread_handle);
                    // SAFETY: `thread_handle.0` has `THREAD_SUSPEND_RESUME`.
                    let prev_count = unsafe { ResumeThread(thread_handle.0) };
                    if prev_count == u32::MAX {
                        return Err(EngineError::Runtime(format!(
                            "ResumeThread(TID {}) failed",
                            entry.th32ThreadID
                        )));
                    }
                    resumed += 1;
                }
                entry.dwSize = THREAD_ENTRY_SIZE;
                // SAFETY: Continuing thread snapshot enumeration.
                if unsafe { Thread32Next(snapshot.0, &mut entry) }.is_err() {
                    break;
                }
            }
        }

        if resumed == 0 {
            return Err(EngineError::Runtime(format!(
                "no suspended primary thread found to resume for PID {pid}"
            )));
        }
        Ok(())
    }

    pub(super) fn attach_kill_on_close_job(child: &Child) -> Result<SendHandle, EngineError> {
        // SAFETY: Passing `None` creates an anonymous local Job Object.
        let job = unsafe { CreateJobObjectW(None, None) }
            .map_err(|err| EngineError::Runtime(format!("CreateJobObjectW failed: {err}")))?;
        let guard = SendHandle(job);

        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

        // SAFETY: `guard.0` is a valid Job Object handle and `limits` matches
        // `JobObjectExtendedLimitInformation` with exact byte size.
        unsafe {
            SetInformationJobObject(
                guard.0,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                JOB_LIMIT_INFO_SIZE,
            )
        }
        .map_err(|err| EngineError::Runtime(format!("SetInformationJobObject failed: {err}")))?;

        let process_handle = HANDLE(child.as_raw_handle());
        // SAFETY: `guard.0` is a valid Job Object handle and `process_handle` comes from an active `Child`.
        unsafe { AssignProcessToJobObject(guard.0, process_handle) }.map_err(|err| {
            EngineError::Runtime(format!("AssignProcessToJobObject failed: {err}"))
        })?;

        Ok(guard)
    }
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use super::*;
    use crate::probe::configure_background_command;

    #[test]
    fn dropping_job_object_terminates_assigned_child_process() {
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "ping -n 30 127.0.0.1 >nul"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        configure_background_command(&mut cmd);

        let (mut child, guard) =
            ProcessJobGuard::spawn_attached(&mut cmd).expect("spawn suspended and attach job");

        assert!(
            child.try_wait().expect("try_wait").is_none(),
            "child should be resumed and running while job guard is alive"
        );

        // Dropping the Job Object handle must immediately terminate the child without calling child.kill().
        drop(guard);

        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(_status) = child.try_wait().expect("try_wait after drop") {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "child process survived Job Object handle close"
            );
            std::thread::sleep(Duration::from_millis(25));
        }

        // Also verify a short-lived process spawned via CREATE_SUSPENDED + ResumeThread completes normally.
        let mut echo_cmd = Command::new("cmd");
        echo_cmd
            .args(["/C", "echo speedia-resumed"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let (echo_child, _echo_guard) =
            ProcessJobGuard::spawn_attached(&mut echo_cmd).expect("spawn echo in job");
        let output = echo_child.wait_with_output().expect("wait echo output");
        assert!(output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("speedia-resumed"),
            "suspended child did not execute after resume"
        );
    }
}
