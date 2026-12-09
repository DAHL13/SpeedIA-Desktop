//! Windows Job Object guard ensuring child engine processes die if SpeedIA exits or crashes.

use std::process::Child;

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

    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };

    use super::*;

    #[derive(Debug)]
    pub(super) struct SendHandle(HANDLE);

    // SAFETY: Win32 Job Object handles are kernel handles safe to transfer across threads and
    // close from any thread via `CloseHandle`.
    unsafe impl Send for SendHandle {}
    unsafe impl Sync for SendHandle {}

    impl Drop for SendHandle {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `self.0` was returned by `CreateJobObjectW` and has not been closed yet.
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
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
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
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

        let mut child = cmd.spawn().expect("spawn test child");
        let guard = ProcessJobGuard::attach(&child).expect("attach job object");

        assert!(
            child.try_wait().expect("try_wait").is_none(),
            "child should still be running while job guard is alive"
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
    }
}
