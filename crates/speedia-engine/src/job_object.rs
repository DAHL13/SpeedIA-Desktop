//! Cross-platform process containment guard ensuring child engine processes die if SpeedIA exits or crashes.
//!
//! - **Windows:** Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, attached atomically via
//!   `CREATE_SUSPENDED` -> `AssignProcessToJobObject` -> `ResumeThread`.
//! - **Linux:** Isolated process group via `setpgid(0, 0)` in `pre_exec`, plus
//!   `PR_SET_PDEATHSIG(SIGTERM)` + parent-PID race guard (executed from a dedicated
//!   process-lifetime spawner thread so ephemeral worker-thread exits never kill live children),
//!   and process-group termination (`kill(-pgid, SIGTERM)` with bounded `SIGKILL` escalation) on
//!   explicit stop or [`Drop`]. Note: `PR_SET_PDEATHSIG` applies to the direct child only and is
//!   not inherited across `fork()` to grandchildren (such as `ollama runner`).
//! - **macOS (Decision D43):** Isolated process group via `setpgid(0, 0)` and group termination on
//!   explicit stop or [`Drop`]. macOS does not provide `PR_SET_PDEATHSIG`, so **if SpeedIA is
//!   force-killed (`SIGKILL`) or crashes abruptly, the child engine process may remain running**.

use std::process::{Child, Command};

use crate::EngineError;

/// Owns an OS process containment guard (Windows Job Object or Unix process group).
///
/// Dropping this guard terminates the child process and any descendants cleanly.
#[derive(Debug)]
pub struct ProcessJobGuard {
    #[cfg(target_os = "windows")]
    handle: Option<win32::SendHandle>,
    #[cfg(unix)]
    pgid: Option<i32>,
}

/// Returns `true` when `kill(-pgid, ...)` should stop retrying/escalating immediately.
///
/// Both `ESRCH` (group no longer exists) and `EPERM` (group belongs to another user, e.g. PID
/// reuse) must abort further signaling immediately without sleeping or sending `SIGKILL`.
#[cfg_attr(not(any(unix, test)), allow(dead_code))]
pub(crate) fn should_stop_group_signaling_errno(errno: i32, esrch: i32, eperm: i32) -> bool {
    errno == esrch || errno == eperm
}

impl ProcessJobGuard {
    /// Spawns `cmd` and atomically places the child inside OS process containment before
    /// it executes its first instruction.
    pub fn spawn_attached(cmd: &mut Command) -> Result<(Child, Self), EngineError> {
        #[cfg(target_os = "windows")]
        {
            win32::spawn_suspended_and_attach(cmd)
        }
        #[cfg(unix)]
        {
            unix_impl::spawn_in_process_group(cmd)
        }
        #[cfg(not(any(target_os = "windows", unix)))]
        {
            let child = cmd
                .spawn()
                .map_err(|err| EngineError::Runtime(format!("failed to spawn child: {err}")))?;
            Ok((child, Self {}))
        }
    }

    /// Attaches an already-spawned `child` to a containment guard.
    ///
    /// On Unix, verifies `getpgid(pid) == pid` and refuses processes that are not their own
    /// process group leader so `Drop` can never signal an unrelated process group.
    pub fn attach(child: &Child) -> Result<Self, EngineError> {
        #[cfg(target_os = "windows")]
        {
            let handle = win32::attach_kill_on_close_job(child)?;
            Ok(Self {
                handle: Some(handle),
            })
        }
        #[cfg(unix)]
        {
            let raw_pid = i32::try_from(child.id())
                .ok()
                .filter(|&p| p > 1)
                .ok_or_else(|| {
                    EngineError::Runtime(
                        "refusing to attach ProcessJobGuard to invalid Unix PID".to_owned(),
                    )
                })?;
            // SAFETY: `getpgid` is a POSIX query syscall taking a scalar PID.
            let pgid = unsafe { libc::getpgid(raw_pid) };
            if pgid != raw_pid {
                return Err(EngineError::Runtime(format!(
                    "refusing to attach ProcessJobGuard to Unix PID {raw_pid}: not a process group leader (pgid={pgid})"
                )));
            }
            Ok(Self { pgid: Some(pgid) })
        }
        #[cfg(not(any(target_os = "windows", unix)))]
        {
            let _ = child;
            Ok(Self {})
        }
    }

    /// Terminates the contained process group (Unix) or closes the Job Object (Windows) and
    /// disarms this guard so subsequent `Drop` is a safe no-op.
    pub fn terminate_and_disarm(&mut self) {
        #[cfg(target_os = "windows")]
        {
            let _ = self.handle.take();
        }
        #[cfg(unix)]
        {
            if let Some(pgid) = self.pgid.take() {
                unix_impl::terminate_process_group(pgid);
            }
        }
    }

    /// Returns `true` when this guard still owns an active containment handle/process group.
    #[cfg(test)]
    pub(crate) fn is_armed(&self) -> bool {
        #[cfg(target_os = "windows")]
        {
            self.handle.is_some()
        }
        #[cfg(unix)]
        {
            self.pgid.is_some()
        }
        #[cfg(not(any(target_os = "windows", unix)))]
        {
            false
        }
    }
}

/// Terminates and disarms `job_guard` **before** reaping `child` with `wait()`.
///
/// On Unix this guarantees the child PID/PGID remains reserved by the kernel while
/// `kill(-pgid, SIGTERM/SIGKILL)` runs, preventing signals from hitting a recycled group.
pub fn terminate_child_and_guard(child: &mut Child, job_guard: Option<&mut ProcessJobGuard>) {
    if let Some(guard) = job_guard {
        guard.terminate_and_disarm();
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Non-blocking check for child exit that signals `SIGTERM` to the isolated process group while
/// the leader's PID/PGID is still reserved, reaps the zombie leader, and only waits/escalates to
/// `SIGKILL` if non-leader descendants remain alive.
pub fn poll_child_exit_and_cleanup(
    child: &mut Child,
    job_guard: Option<&mut ProcessJobGuard>,
) -> std::io::Result<Option<std::process::ExitStatus>> {
    #[cfg(unix)]
    {
        let exited = unix_impl::child_has_exited_nowait(child.id())?;
        if !exited {
            return Ok(None);
        }
        let pgid_opt = job_guard.and_then(|g| g.pgid.take());
        if let Some(pgid) = pgid_opt
            && pgid > 1
        {
            // SAFETY: Negative PID targets the dedicated child process group while zombie reserves PGID.
            let _ = unsafe { libc::kill(-pgid, libc::SIGTERM) };
            let reaped = child.try_wait();
            // After reaping the leader, `kill(-pgid, 0)` returns ESRCH immediately if no grandchildren remain.
            // SAFETY: Signal `0` probes whether any non-leader process remains in `-pgid`.
            if unsafe { libc::kill(-pgid, 0) } == 0 {
                unix_impl::wait_and_kill_group(pgid);
            }
            return reaped;
        }
        child.try_wait()
    }
    #[cfg(not(unix))]
    {
        let status = child.try_wait()?;
        if status.is_some()
            && let Some(guard) = job_guard
        {
            guard.terminate_and_disarm();
        }
        Ok(status)
    }
}

#[cfg(unix)]
impl Drop for ProcessJobGuard {
    fn drop(&mut self) {
        if let Some(pgid) = self.pgid.take() {
            unix_impl::terminate_process_group(pgid);
        }
    }
}

#[cfg(not(any(target_os = "windows", unix)))]
impl Drop for ProcessJobGuard {
    fn drop(&mut self) {}
}

#[cfg(unix)]
mod unix_impl {
    use std::os::unix::process::CommandExt;
    use std::time::{Duration, Instant};

    use super::*;

    pub(super) fn spawn_in_process_group(
        cmd: &mut Command,
    ) -> Result<(Child, ProcessJobGuard), EngineError> {
        #[cfg(target_os = "linux")]
        // SAFETY: `getpid` is async-signal-safe and takes no pointers.
        let parent_pid = unsafe { libc::getpid() };

        // SAFETY: The `pre_exec` closure runs between `fork` and `exec` and invokes only
        // async-signal-safe syscalls (`setpgid`, Linux `prctl`, `getppid`, `_exit`) without allocating.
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
                    // Close the fork/parent-death race window if parent exited before `prctl`.
                    if libc::getppid() != parent_pid {
                        libc::_exit(1);
                    }
                }
                Ok(())
            });
        }

        #[cfg(target_os = "linux")]
        let child = spawn_via_process_lifetime_thread(cmd)?;

        #[cfg(not(target_os = "linux"))]
        let child = cmd
            .spawn()
            .map_err(|err| EngineError::Runtime(format!("failed to spawn child process: {err}")))?;

        let pgid = i32::try_from(child.id()).ok().filter(|&p| p > 1);
        Ok((child, ProcessJobGuard { pgid }))
    }

    #[cfg(target_os = "linux")]
    fn spawn_via_process_lifetime_thread(cmd: &mut Command) -> Result<Child, EngineError> {
        use std::sync::{Mutex, OnceLock, mpsc};

        struct SpawnRequest {
            cmd: Command,
            reply: mpsc::SyncSender<(Command, std::io::Result<Child>)>,
        }

        fn start_spawner_thread() -> Result<mpsc::Sender<SpawnRequest>, EngineError> {
            let (tx, rx) = mpsc::channel::<SpawnRequest>();
            std::thread::Builder::new()
                .name("speedia-linux-pdeathsig-spawner".to_owned())
                .spawn(move || {
                    // On Linux, `PR_SET_PDEATHSIG` fires when the *spawning OS thread* exits, not
                    // when the whole process exits. Keeping this single thread alive for the entire
                    // process lifetime guarantees worker-thread exits never terminate live engines,
                    // while process crashes/SIGKILL still deliver SIGTERM to all contained children.
                    while let Ok(mut req) = rx.recv() {
                        let res = req.cmd.spawn();
                        let _ = req.reply.send((req.cmd, res));
                    }
                })
                .map_err(|err| {
                    EngineError::Runtime(format!(
                        "failed to start Linux process spawner thread: {err}"
                    ))
                })?;
            Ok(tx)
        }

        static SPAWNER: OnceLock<Mutex<Option<mpsc::Sender<SpawnRequest>>>> = OnceLock::new();
        let slot_mutex = SPAWNER.get_or_init(|| Mutex::new(None));

        let mut owned_cmd = std::mem::replace(cmd, Command::new(""));
        let mut last_err: Option<EngineError> = None;
        for _ in 0..2 {
            let (reply_tx, reply_rx) = mpsc::sync_channel(1);
            let req = SpawnRequest {
                cmd: owned_cmd,
                reply: reply_tx,
            };
            let send_outcome = {
                let mut guard = slot_mutex
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if guard.is_none() {
                    match start_spawner_thread() {
                        Ok(tx) => *guard = Some(tx),
                        Err(err) => {
                            *cmd = req.cmd;
                            return Err(err);
                        }
                    }
                }
                match guard.as_ref() {
                    Some(tx) => match tx.send(req) {
                        Ok(()) => Ok(()),
                        Err(send_err) => {
                            // Clear dead sender so next iteration can recreate the spawner thread.
                            *guard = None;
                            Err(send_err.0.cmd)
                        }
                    },
                    None => Err(req.cmd),
                }
            };

            match send_outcome {
                Ok(()) => match reply_rx.recv() {
                    Ok((returned_cmd, res)) => {
                        *cmd = returned_cmd;
                        return res.map_err(|err| {
                            EngineError::Runtime(format!("failed to spawn child process: {err}"))
                        });
                    }
                    Err(_) => {
                        return Err(EngineError::Runtime(
                            "Linux process spawner thread exited unexpectedly".to_owned(),
                        ));
                    }
                },
                Err(returned_cmd) => {
                    owned_cmd = returned_cmd;
                    last_err = Some(EngineError::Runtime(
                        "Linux process spawner thread is unavailable".to_owned(),
                    ));
                }
            }
        }
        *cmd = owned_cmd;
        Err(last_err.unwrap_or_else(|| {
            EngineError::Runtime("Linux process spawner thread is unavailable".to_owned())
        }))
    }

    pub(super) fn child_has_exited_nowait(pid: u32) -> std::io::Result<bool> {
        let raw_pid = i32::try_from(pid).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "child PID out of range")
        })?;
        loop {
            // SAFETY: `siginfo_t` is plain C data valid when zero-initialized.
            let mut siginfo: libc::siginfo_t = unsafe { std::mem::zeroed() };
            // SAFETY: `WNOWAIT` inspects exit state without reaping the zombie PID/PGID.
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

    pub(super) fn terminate_process_group(pgid: i32) {
        if pgid <= 1 {
            return;
        }
        // SAFETY: Negative PID targets the dedicated child process group created by `setpgid(0, 0)`.
        let rc = unsafe { libc::kill(-pgid, libc::SIGTERM) };
        if rc != 0 {
            let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            if should_stop_group_signaling_errno(err, libc::ESRCH, libc::EPERM) {
                return;
            }
        }

        wait_and_kill_group(pgid);
    }

    pub(super) fn wait_and_kill_group(pgid: i32) {
        let deadline = Instant::now() + Duration::from_millis(200);
        while Instant::now() < deadline {
            // SAFETY: Signal `0` probes whether any process remains in `-pgid`.
            if unsafe { libc::kill(-pgid, 0) } != 0 {
                let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
                if should_stop_group_signaling_errno(err, libc::ESRCH, libc::EPERM) {
                    return;
                }
            }
            std::thread::sleep(Duration::from_millis(15));
        }

        // SAFETY: Escalate to `SIGKILL` for any remaining descendants in the isolated process group.
        let _ = unsafe { libc::kill(-pgid, libc::SIGKILL) };
    }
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

        Ok((
            child,
            ProcessJobGuard {
                handle: Some(handle),
            },
        ))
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

    #[test]
    fn terminate_and_poll_helpers_disarm_guard_before_or_upon_exit() {
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "ping -n 30 127.0.0.1 >nul"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        configure_background_command(&mut cmd);

        let (mut child, mut guard) =
            ProcessJobGuard::spawn_attached(&mut cmd).expect("spawn attached");
        assert!(guard.is_armed());
        assert!(
            poll_child_exit_and_cleanup(&mut child, Some(&mut guard))
                .expect("poll alive")
                .is_none()
        );
        assert!(guard.is_armed());

        terminate_child_and_guard(&mut child, Some(&mut guard));
        assert!(!guard.is_armed());
        // Second disarm must be a safe no-op.
        guard.terminate_and_disarm();
        assert!(!guard.is_armed());
    }
}

#[cfg(test)]
mod common_tests {
    use super::*;

    #[test]
    fn stop_group_signaling_checks_both_esrch_and_eperm() {
        const ESRCH: i32 = 3;
        const EPERM: i32 = 1;
        const EINTR: i32 = 4;
        assert!(should_stop_group_signaling_errno(ESRCH, ESRCH, EPERM));
        assert!(should_stop_group_signaling_errno(EPERM, ESRCH, EPERM));
        assert!(!should_stop_group_signaling_errno(EINTR, ESRCH, EPERM));
        assert!(!should_stop_group_signaling_errno(0, ESRCH, EPERM));
    }

    #[test]
    fn docs_document_macos_sigkill_containment_limit_d43() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..");
        let security_md =
            std::fs::read_to_string(root.join("SECURITY.md")).expect("read SECURITY.md");
        let context_md =
            std::fs::read_to_string(root.join("docs/audit/CONTEXTO_AUDITORIA_SpeedIA.md"))
                .expect("read CONTEXTO_AUDITORIA_SpeedIA.md");
        assert!(
            security_md.contains("macOS") && security_md.contains("SIGKILL"),
            "SECURITY.md must document macOS SIGKILL limitation (D43)"
        );
        assert!(
            context_md.contains("macOS")
                && context_md.contains("SIGKILL")
                && context_md.contains("D43"),
            "CONTEXTO_AUDITORIA_SpeedIA.md must document macOS SIGKILL limitation (D43)"
        );
    }
}

#[cfg(all(test, unix))]
mod unix_tests {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn spawn_attached_from_ephemeral_thread_survives_thread_exit_and_terminates_on_drop() {
        let (mut child, mut guard) = std::thread::spawn(|| {
            let mut cmd = Command::new("sleep");
            cmd.arg("30")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            ProcessJobGuard::spawn_attached(&mut cmd).expect("spawn sleep in process group")
        })
        .join()
        .expect("spawner thread did not panic");

        // Give the kernel time to deliver any spurious thread-exit PDEATHSIG.
        std::thread::sleep(Duration::from_millis(150));
        assert!(
            poll_child_exit_and_cleanup(&mut child, Some(&mut guard))
                .expect("poll alive")
                .is_none(),
            "child must remain alive after ephemeral spawning thread exits"
        );
        assert!(guard.is_armed());

        terminate_child_and_guard(&mut child, Some(&mut guard));
        assert!(!guard.is_armed());
    }

    #[test]
    fn poll_child_exit_disarms_guard_before_reaping_and_attach_rejects_non_leader() {
        let mut short_cmd = Command::new("true");
        short_cmd
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let (mut child, mut guard) =
            ProcessJobGuard::spawn_attached(&mut short_cmd).expect("spawn true");

        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(status) =
                poll_child_exit_and_cleanup(&mut child, Some(&mut guard)).expect("poll exit")
            {
                assert!(status.success());
                assert!(!guard.is_armed(), "guard must be disarmed before reaping");
                break;
            }
            assert!(Instant::now() < deadline, "timed out waiting for true");
            std::thread::sleep(Duration::from_millis(15));
        }

        // A plain child spawned without setpgid(0, 0) shares our pgid and must be rejected.
        let mut plain_child = Command::new("sleep")
            .arg("5")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn plain child");
        let attach_res = ProcessJobGuard::attach(&plain_child);
        let _ = plain_child.kill();
        let _ = plain_child.wait();
        assert!(
            attach_res.is_err(),
            "attach must refuse non-group-leader Unix child"
        );
    }
}
