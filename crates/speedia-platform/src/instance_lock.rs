//! Cross-process instance exclusion (Windows Named Mutex / Unix flock) and exclusive
//! file locking around `restore.json` read-modify-write cycles.

use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::PlatformError;

const DEFAULT_JOURNAL_LOCK_TIMEOUT: Duration = Duration::from_secs(5);

fn open_secure_lock_file(lock_path: &Path) -> Result<File, PlatformError> {
    if let Ok(meta) = fs::symlink_metadata(lock_path)
        && (meta.file_type().is_symlink() || !meta.is_file())
    {
        return Err(PlatformError::InvalidState(format!(
            "refusing non-regular or symlinked lock file '{}'",
            lock_path.display()
        )));
    }
    let mut opts = OpenOptions::new();
    opts.create(true).read(true).write(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    opts.open(lock_path).map_err(|err| {
        PlatformError::CommandFailed(format!(
            "failed to open lock file '{}': {err}",
            lock_path.display()
        ))
    })
}

/// Exclusive cross-process lock serializing read-modify-write access to `restore.json`.
///
/// Uses OS-native `LockFileEx` on Windows and `flock` on Unix via [`std::fs::File::try_lock`]
/// with a bounded timeout (H5-11), automatically releasing when dropped or when the owning
/// process crashes.
#[derive(Debug)]
pub struct JournalFileLock {
    _file: File,
}

impl Drop for JournalFileLock {
    fn drop(&mut self) {
        // Explicitly unlock before closing so a concurrently `fork()`'d child awaiting
        // `execve()` cannot keep the Unix `flock` held via a duplicated file descriptor.
        let _ = self._file.unlock();
    }
}

impl JournalFileLock {
    /// Acquires the exclusive lock file next to `journal_path` (`restore.json.lock`) within a
    /// default bounded timeout of 5 seconds.
    pub fn acquire(journal_path: &Path) -> Result<Self, PlatformError> {
        Self::acquire_with_timeout(journal_path, DEFAULT_JOURNAL_LOCK_TIMEOUT)
    }

    /// Acquires the exclusive lock file next to `journal_path` within `timeout`.
    pub fn acquire_with_timeout(
        journal_path: &Path,
        timeout: Duration,
    ) -> Result<Self, PlatformError> {
        let lock_path = journal_lock_path(journal_path);
        if let Some(parent) = lock_path.parent()
            && !parent.as_os_str().is_empty()
        {
            speedia_core::ensure_private_dir(parent).map_err(|err| {
                PlatformError::CommandFailed(format!(
                    "failed to prepare journal lock directory '{}': {err}",
                    parent.display()
                ))
            })?;
        }
        let file = open_secure_lock_file(&lock_path)?;
        let deadline = Instant::now() + timeout;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Self { _file: file }),
                Err(std::fs::TryLockError::WouldBlock) => {
                    if Instant::now() >= deadline {
                        return Err(PlatformError::CommandFailed(format!(
                            "timed out after {} ms waiting for exclusive lock on '{}'",
                            timeout.as_millis(),
                            lock_path.display()
                        )));
                    }
                    std::thread::sleep(Duration::from_millis(15));
                }
                Err(std::fs::TryLockError::Error(err)) => {
                    return Err(PlatformError::CommandFailed(format!(
                        "failed to acquire exclusive lock on '{}': {err}",
                        lock_path.display()
                    )));
                }
            }
        }
    }
}

fn journal_lock_path(journal_path: &Path) -> PathBuf {
    let mut os = journal_path.as_os_str().to_os_string();
    os.push(".lock");
    PathBuf::from(os)
}

/// Cross-process single-instance exclusion guard scoped to a SpeedIA data directory.
///
/// On Windows this acquires a named kernel mutex (`Local\SpeedIA-Engine-<hash>`) with
/// `bInitialOwner = false` so the handle can be safely transferred across threads and is
/// automatically released by the OS kernel if the process terminates abruptly.
/// On Unix it acquires a non-blocking exclusive advisory lock on `<scope_dir>/speedia-instance.lock`.
#[derive(Debug)]
pub struct InstanceLock {
    #[cfg(target_os = "windows")]
    _inner: win32_mutex::Win32NamedMutex,
    #[cfg(not(target_os = "windows"))]
    _file: File,
}

#[cfg(not(target_os = "windows"))]
impl Drop for InstanceLock {
    fn drop(&mut self) {
        // Explicitly invoke `LOCK_UN` (`flock`) before closing the fd. On Unix/macOS,
        // closing one fd does not release an `flock` while a concurrently `fork()`'d
        // child awaiting `execve()` still references the same open file description.
        let _ = self._file.unlock();
    }
}

impl InstanceLock {
    /// Attempts to acquire exclusive engine ownership for `scope_dir` without blocking.
    ///
    /// Returns an error if another SpeedIA instance (GUI or CLI) already holds the engine lock.
    pub fn try_acquire(scope_dir: &Path) -> Result<Self, PlatformError> {
        Self::try_acquire_named(
            scope_dir,
            "SpeedIA-Engine",
            "speedia-instance.lock",
            "engine",
        )
    }

    /// Attempts to acquire exclusive desktop-app ownership for `scope_dir` without blocking.
    ///
    /// Uses a distinct namespace (`SpeedIA-App` / `speedia-app.lock`) so the desktop shell
    /// lock coexists cleanly with the `EngineManager` lock (replaces `tauri-plugin-single-instance`
    /// to eliminate the `zbus` / `RUSTSEC-2026-0724` dependency).
    pub fn try_acquire_app(scope_dir: &Path) -> Result<Self, PlatformError> {
        Self::try_acquire_named(scope_dir, "SpeedIA-App", "speedia-app.lock", "application")
    }

    fn try_acquire_named(
        scope_dir: &Path,
        win_prefix: &str,
        unix_file_name: &str,
        kind_label: &str,
    ) -> Result<Self, PlatformError> {
        speedia_core::ensure_private_dir(scope_dir).map_err(|err| {
            PlatformError::CommandFailed(format!(
                "failed to prepare instance lock directory '{}': {err}",
                scope_dir.display()
            ))
        })?;
        #[cfg(target_os = "windows")]
        {
            let _ = (unix_file_name, kind_label);
            let name = windows_mutex_name(win_prefix, scope_dir);
            let _inner = win32_mutex::Win32NamedMutex::try_create(&name, kind_label)?;
            Ok(Self { _inner })
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = win_prefix;
            let lock_path = scope_dir.join(unix_file_name);
            let file = open_secure_lock_file(&lock_path)?;
            match file.try_lock() {
                Ok(()) => Ok(Self { _file: file }),
                Err(std::fs::TryLockError::WouldBlock) => {
                    Err(PlatformError::InstanceAlreadyRunning(format!(
                        "Another SpeedIA instance is already running an {kind_label} for this data directory."
                    )))
                }
                Err(std::fs::TryLockError::Error(err)) => {
                    Err(PlatformError::CommandFailed(format!(
                        "failed to acquire instance lock '{}': {err}",
                        lock_path.display()
                    )))
                }
            }
        }
    }
}

/// Atomically writes a focus-handoff signal file so the running desktop window restores and focuses.
pub fn write_app_focus_signal(signal_path: &Path, timestamp_ms: u64) -> Result<(), PlatformError> {
    if let Ok(meta) = fs::symlink_metadata(signal_path)
        && (speedia_core::models::is_symlink_or_junction(&meta) || !meta.is_file())
    {
        return Err(PlatformError::InvalidState(format!(
            "refusing non-regular or symlinked focus signal '{}'",
            signal_path.display()
        )));
    }
    let payload = format!("{{\"requested_at_unix_ms\":{timestamp_ms}}}\n");
    speedia_core::write_atomic_unique(signal_path, payload.as_bytes()).map_err(|err| {
        PlatformError::CommandFailed(format!(
            "failed to write focus signal '{}': {err}",
            signal_path.display()
        ))
    })
}

/// Consumes a pending focus-handoff signal file if present as a regular (non-symlink) file.
pub fn take_app_focus_signal(signal_path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(signal_path) else {
        return false;
    };
    if speedia_core::models::is_symlink_or_junction(&meta) || !meta.is_file() {
        return false;
    }
    fs::remove_file(signal_path).is_ok()
}

#[cfg(target_os = "windows")]
fn windows_mutex_name(prefix: &str, scope_dir: &Path) -> String {
    use sha2::{Digest, Sha256};

    let normalized = fs::canonicalize(scope_dir)
        .unwrap_or_else(|_| scope_dir.to_path_buf())
        .to_string_lossy()
        .to_ascii_lowercase();
    let digest = Sha256::digest(normalized.as_bytes());
    let mut hex = String::with_capacity(32);
    for byte in &digest[..16] {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    format!("Local\\{prefix}-{hex}")
}

#[cfg(target_os = "windows")]
mod win32_mutex {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::core::PCWSTR;

    use crate::PlatformError;

    #[derive(Debug)]
    pub(super) struct Win32NamedMutex(HANDLE);

    // SAFETY: The mutex is created with `bInitialOwner = false`, so it has no owning thread
    // affinity; `CloseHandle` is thread-safe and destroys the named kernel object once the
    // final handle closes.
    unsafe impl Send for Win32NamedMutex {}
    unsafe impl Sync for Win32NamedMutex {}

    impl Win32NamedMutex {
        pub(super) fn try_create(name: &str, kind_label: &str) -> Result<Self, PlatformError> {
            let wide: Vec<u16> = OsStr::new(name)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();

            // SAFETY: `wide` is NUL-terminated UTF-16. `bInitialOwner = false` creates/opens
            // the kernel object without thread-bound ownership; `GetLastError() == ERROR_ALREADY_EXISTS`
            // reliably detects an existing live instance holding the same named mutex.
            let handle =
                unsafe { CreateMutexW(None, false, PCWSTR(wide.as_ptr())) }.map_err(|err| {
                    PlatformError::CommandFailed(format!("CreateMutexW('{name}') failed: {err}"))
                })?;

            // SAFETY: `GetLastError` immediately inspects the result of `CreateMutexW` on this thread.
            let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
            if already_exists {
                // SAFETY: Close the duplicate handle immediately since another instance owns the lock.
                unsafe {
                    let _ = CloseHandle(handle);
                }
                return Err(PlatformError::InstanceAlreadyRunning(format!(
                    "Another SpeedIA instance is already running an {kind_label} for this data directory."
                )));
            }

            Ok(Self(handle))
        }
    }

    impl Drop for Win32NamedMutex {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `self.0` was created by `CreateMutexW` and is closed once on drop.
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_lock_prevents_concurrent_acquisition_and_releases_on_drop() {
        let dir =
            std::env::temp_dir().join(format!("speedia_instance_lock_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        let first = InstanceLock::try_acquire(&dir).expect("first instance lock succeeds");
        // Simulate another component (such as JournalFileLock) creating `dir` after lock acquisition.
        fs::create_dir_all(&dir).expect("ensure dir exists");
        let second = InstanceLock::try_acquire(&dir);
        assert!(
            second.is_err(),
            "second instance lock for same data dir must fail even when dir did not exist initially"
        );

        drop(first);

        let third =
            InstanceLock::try_acquire(&dir).expect("instance lock succeeds again after drop");
        drop(third);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn app_lock_coexists_with_engine_lock_and_focus_signal_is_single_use() {
        let dir =
            std::env::temp_dir().join(format!("speedia_app_lock_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        let app_lock = InstanceLock::try_acquire_app(&dir).expect("app lock succeeds");
        let dup_app = InstanceLock::try_acquire_app(&dir);
        assert!(matches!(
            dup_app,
            Err(PlatformError::InstanceAlreadyRunning(_))
        ));

        // Engine lock uses a distinct namespace so it can coexist with the app shell lock.
        let engine_lock =
            InstanceLock::try_acquire(&dir).expect("engine lock must coexist with app lock");

        let signal = dir.join("app_focus.signal");
        assert!(!take_app_focus_signal(&signal));
        write_app_focus_signal(&signal, 1_766_800_000_000).expect("write focus signal");
        assert!(take_app_focus_signal(&signal));
        assert!(!take_app_focus_signal(&signal));

        drop(engine_lock);
        drop(app_lock);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn journal_file_lock_can_be_acquired_and_released() {
        let dir =
            std::env::temp_dir().join(format!("speedia_journal_lock_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        let journal_path = dir.join("restore.json");

        {
            let _lock = JournalFileLock::acquire(&journal_path).expect("acquire journal lock");
            assert!(journal_lock_path(&journal_path).is_file());
        }
        let _lock2 = JournalFileLock::acquire(&journal_path).expect("reacquire after drop");
        drop(_lock2);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn journal_file_lock_times_out_when_held_and_rejects_directory_target() {
        let dir = std::env::temp_dir().join(format!(
            "speedia_journal_lock_timeout_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        let journal_path = dir.join("restore.json");

        let held = JournalFileLock::acquire(&journal_path).expect("first lock");
        let start = Instant::now();
        let err = JournalFileLock::acquire_with_timeout(&journal_path, Duration::from_millis(80));
        assert!(err.is_err(), "second lock must time out while held");
        assert!(start.elapsed() < Duration::from_secs(2));
        drop(held);

        let dir_journal = dir.join("dir_restore.json");
        fs::create_dir_all(journal_lock_path(&dir_journal)).expect("create blocking dir");
        assert!(
            JournalFileLock::acquire_with_timeout(&dir_journal, Duration::from_millis(50)).is_err(),
            "directory at lock path must be rejected"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn unix_drop_explicitly_unlocks_flock_even_with_duplicated_open_file_description() {
        let dir = std::env::temp_dir().join(format!(
            "speedia_instance_lock_dup_fd_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);

        // Simulate a concurrently `fork()`'d child holding a duplicate fd to the same open
        // file description before `O_CLOEXEC` closes it at `execve()`.
        let first = InstanceLock::try_acquire(&dir).expect("first instance lock succeeds");
        let inherited_dup = first._file.try_clone().expect("dup instance lock fd");
        drop(first);

        let second = InstanceLock::try_acquire(&dir)
            .expect("instance lock must release on drop even with duplicated fd");
        drop(inherited_dup);
        drop(second);

        let journal_path = dir.join("restore.json");
        let j1 = JournalFileLock::acquire(&journal_path).expect("first journal lock");
        let j_dup = j1._file.try_clone().expect("dup journal lock fd");
        drop(j1);
        let j2 = JournalFileLock::acquire_with_timeout(&journal_path, Duration::from_millis(50))
            .expect("journal lock must release on drop even with duplicated fd");
        drop(j_dup);
        drop(j2);

        let _ = fs::remove_dir_all(&dir);
    }
}
