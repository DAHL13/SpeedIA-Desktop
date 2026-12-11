//! Cross-process instance exclusion (Windows Named Mutex / Unix flock) and exclusive
//! file locking around `restore.json` read-modify-write cycles.

use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};

use crate::PlatformError;

/// Exclusive cross-process lock serializing read-modify-write access to `restore.json`.
///
/// Uses OS-native `LockFileEx` on Windows and `flock` on Unix via [`std::fs::File::lock`],
/// automatically releasing when dropped or when the owning process crashes.
#[derive(Debug)]
pub struct JournalFileLock {
    _file: File,
}

impl JournalFileLock {
    /// Blocks until the exclusive lock file next to `journal_path` (`restore.lock`) is acquired.
    pub fn acquire(journal_path: &Path) -> Result<Self, PlatformError> {
        let lock_path = journal_lock_path(journal_path);
        if let Some(parent) = lock_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|err| {
                PlatformError::CommandFailed(format!(
                    "failed to create journal lock directory '{}': {err}",
                    parent.display()
                ))
            })?;
        }
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|err| {
                PlatformError::CommandFailed(format!(
                    "failed to open restore lock file '{}': {err}",
                    lock_path.display()
                ))
            })?;
        file.lock().map_err(|err| {
            PlatformError::CommandFailed(format!(
                "failed to acquire exclusive lock on '{}': {err}",
                lock_path.display()
            ))
        })?;
        Ok(Self { _file: file })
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

impl InstanceLock {
    /// Attempts to acquire exclusive ownership for `scope_dir` without blocking.
    ///
    /// Returns an error if another SpeedIA instance (GUI or CLI) already holds the lock.
    pub fn try_acquire(scope_dir: &Path) -> Result<Self, PlatformError> {
        fs::create_dir_all(scope_dir).map_err(|err| {
            PlatformError::CommandFailed(format!(
                "failed to create instance lock directory '{}': {err}",
                scope_dir.display()
            ))
        })?;
        #[cfg(target_os = "windows")]
        {
            let name = windows_mutex_name(scope_dir);
            let _inner = win32_mutex::Win32NamedMutex::try_create(&name)?;
            Ok(Self { _inner })
        }
        #[cfg(not(target_os = "windows"))]
        {
            let lock_path = scope_dir.join("speedia-instance.lock");
            let file = OpenOptions::new()
                .create(true)
                .read(true)
                .write(true)
                .truncate(false)
                .open(&lock_path)
                .map_err(|err| {
                    PlatformError::CommandFailed(format!(
                        "failed to open instance lock '{}': {err}",
                        lock_path.display()
                    ))
                })?;
            match file.try_lock() {
                Ok(()) => Ok(Self { _file: file }),
                Err(std::fs::TryLockError::WouldBlock) => Err(PlatformError::InvalidState(
                    "Another SpeedIA instance is already running an engine for this data directory."
                        .to_owned(),
                )),
                Err(std::fs::TryLockError::Error(err)) => Err(PlatformError::CommandFailed(
                    format!("failed to acquire instance lock '{}': {err}", lock_path.display()),
                )),
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn windows_mutex_name(scope_dir: &Path) -> String {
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
    format!("Local\\SpeedIA-Engine-{hex}")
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
        pub(super) fn try_create(name: &str) -> Result<Self, PlatformError> {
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
                return Err(PlatformError::InvalidState(
                    "Another SpeedIA instance is already running an engine for this data directory."
                        .to_owned(),
                ));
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
}
