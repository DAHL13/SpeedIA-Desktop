//! Standard and portable data directory resolution for SpeedIA (Section 4.1).

use std::path::{Path, PathBuf};

use directories::ProjectDirs;

use crate::EngineError;

/// File placed next to the SpeedIA executable to enable portable `data/` storage.
pub const PORTABLE_FLAG_FILE: &str = "portable.flag";

/// Resolved filesystem paths for configuration, cache, logs, and managed engines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeediaPaths {
    pub config_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub engines_dir: PathBuf,
    pub portable: bool,
}

impl SpeediaPaths {
    /// Resolves paths using `portable.flag` next to the current executable or OS project dirs.
    ///
    /// Fails with a clear error instead of falling back to `%TEMP%\speedia` when no safe
    /// per-user data directory can be determined (Decision D6).
    pub fn resolve() -> Result<Self, EngineError> {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf));
        let proj = ProjectDirs::from("io.github.dahl13", "SpeedIA", "SpeedIA");
        Self::resolve_with_sources(exe_dir.as_deref(), proj.as_ref())
    }

    fn resolve_with_sources(
        exe_dir: Option<&Path>,
        proj: Option<&ProjectDirs>,
    ) -> Result<Self, EngineError> {
        if let Some(dir) = exe_dir
            && let Some(portable) = Self::resolve_for_exe_dir(dir)
        {
            return Ok(portable);
        }

        if let Some(proj) = proj {
            let data_dir = proj.data_local_dir();
            return Ok(Self {
                config_dir: proj.config_local_dir().to_path_buf(),
                cache_dir: proj.cache_dir().to_path_buf(),
                logs_dir: data_dir.join("logs"),
                engines_dir: data_dir.join("engines"),
                portable: false,
            });
        }

        Err(EngineError::Runtime(
            "could not resolve a safe per-user data directory (user profile environment unavailable); \
             create a portable.flag file next to the SpeedIA executable or verify LOCALAPPDATA/HOME"
                .to_owned(),
        ))
    }

    /// Resolves paths relative to an explicit executable directory (honoring `portable.flag`).
    pub fn resolve_for_exe_dir(exe_dir: &Path) -> Option<Self> {
        if exe_dir.join(PORTABLE_FLAG_FILE).is_file() {
            Some(Self::portable_under(&exe_dir.join("data")))
        } else {
            None
        }
    }

    /// Builds an isolated non-portable directory layout under `base` (useful for tests).
    pub fn from_base_dir(base: &Path) -> Self {
        Self {
            config_dir: base.join("config"),
            cache_dir: base.join("cache"),
            logs_dir: base.join("logs"),
            engines_dir: base.join("engines"),
            portable: false,
        }
    }

    fn portable_under(data_dir: &Path) -> Self {
        Self {
            config_dir: data_dir.join("config"),
            cache_dir: data_dir.join("cache"),
            logs_dir: data_dir.join("logs"),
            engines_dir: data_dir.join("engines"),
            portable: true,
        }
    }

    /// Creates all SpeedIA directories if they do not exist yet, rejecting symlinks
    /// and applying restrictive owner-only permissions.
    pub fn ensure_dirs(&self) -> Result<(), EngineError> {
        for dir in [
            &self.config_dir,
            &self.cache_dir,
            &self.logs_dir,
            &self.engines_dir,
        ] {
            if let Ok(meta) = std::fs::symlink_metadata(dir) {
                if meta.file_type().is_symlink() {
                    return Err(EngineError::VerificationFailed(format!(
                        "refusing symlinked SpeedIA data directory '{}'",
                        dir.display()
                    )));
                }
                if !meta.is_dir() {
                    return Err(EngineError::Runtime(format!(
                        "SpeedIA data path '{}' exists and is not a directory",
                        dir.display()
                    )));
                }
            }
            std::fs::create_dir_all(dir).map_err(|err| {
                EngineError::Runtime(format!(
                    "failed to create directory '{}': {err}",
                    dir.display()
                ))
            })?;
            let meta = std::fs::symlink_metadata(dir).map_err(|err| {
                EngineError::Runtime(format!(
                    "failed to inspect directory '{}': {err}",
                    dir.display()
                ))
            })?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(EngineError::VerificationFailed(format!(
                    "refusing non-directory or symlinked SpeedIA data directory '{}'",
                    dir.display()
                )));
            }
            restrict_dir_permissions(dir)?;
        }
        Ok(())
    }

    /// Path to the persisted managed-engines manifest JSON.
    pub fn installed_manifest_path(&self) -> PathBuf {
        self.config_dir.join("installed_engines.json")
    }

    /// Path to persisted engine settings JSON.
    pub fn engine_settings_path(&self) -> PathBuf {
        self.config_dir.join("engine.json")
    }

    /// Path to the Section 6.4 system restoration journal (`restore.json`).
    pub fn restore_journal_path(&self) -> PathBuf {
        self.config_dir.join("restore.json")
    }

    /// Path to persisted tuning profiles JSON (`profiles.json`).
    pub fn profiles_path(&self) -> PathBuf {
        self.config_dir.join("profiles.json")
    }

    /// Path to persisted autotuner benchmark cache (`bench_cache.json`).
    pub fn bench_cache_path(&self) -> PathBuf {
        self.cache_dir.join("bench_cache.json")
    }

    /// Path to resumable autotuner checkpoint (`tuner_checkpoint.json`).
    pub fn tuner_checkpoint_path(&self) -> PathBuf {
        self.cache_dir.join("tuner_checkpoint.json")
    }

    /// Default active log file path for `llama-server`.
    pub fn default_log_path(&self) -> PathBuf {
        self.logs_dir.join("llama-server.log")
    }
}

/// Applies restrictive owner-only permissions to a newly created SpeedIA data directory.
pub(crate) fn restrict_dir_permissions(dir: &Path) -> Result<(), EngineError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).map_err(|err| {
            EngineError::Runtime(format!(
                "failed to set restrictive permissions on '{}': {err}",
                dir.display()
            ))
        })?;
        Ok(())
    }

    #[cfg(target_os = "windows")]
    {
        apply_windows_owner_only_dacl(dir);
        Ok(())
    }

    #[cfg(not(any(unix, target_os = "windows")))]
    {
        let _ = dir;
        Ok(())
    }
}

/// Applies restrictive owner-only permissions (`0o600` on Unix) to a state or log file.
pub fn restrict_file_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

#[cfg(target_os = "windows")]
mod win_acl {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::sync::OnceLock;

    use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        SDDL_REVISION_1, SE_FILE_OBJECT, SetNamedSecurityInfoW,
    };
    use windows::Win32::Security::{
        ACL, DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, GetTokenInformation,
        PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, TOKEN_QUERY, TOKEN_USER,
        TokenUser,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows::core::{BOOL, PCWSTR, PWSTR};

    static CURRENT_USER_SID: OnceLock<Option<String>> = OnceLock::new();

    struct HandleGuard(HANDLE);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `self.0` is an owned Win32 handle opened via `OpenProcessToken`.
                let _ = unsafe { CloseHandle(self.0) };
            }
        }
    }

    struct LocalMemGuard(HLOCAL);
    impl Drop for LocalMemGuard {
        fn drop(&mut self) {
            if !self.0.0.is_null() {
                // SAFETY: `self.0` is an owned Win32 LocalAlloc pointer returned by Security APIs.
                let _ = unsafe { LocalFree(Some(self.0)) };
            }
        }
    }

    pub(super) fn current_user_sid_string() -> Option<&'static str> {
        CURRENT_USER_SID
            .get_or_init(query_current_user_sid_string)
            .as_deref()
    }

    fn query_current_user_sid_string() -> Option<String> {
        let mut raw_token = HANDLE::default();
        // SAFETY: `GetCurrentProcess()` returns a valid pseudo-handle; `raw_token` is initialized on success.
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token) }.ok()?;
        let token = HandleGuard(raw_token);

        let mut needed: u32 = 0;
        // SAFETY: Querying required buffer length with `None` buffer is the documented Win32 pattern.
        let _ = unsafe { GetTokenInformation(token.0, TokenUser, None, 0, &mut needed) };
        if needed == 0 {
            return None;
        }

        let word_count = (needed as usize).div_ceil(std::mem::size_of::<usize>());
        let mut aligned_buf = vec![0_usize; word_count];
        let byte_len = u32::try_from(aligned_buf.len() * std::mem::size_of::<usize>()).ok()?;

        // SAFETY: `aligned_buf` is properly aligned for `TOKEN_USER` and at least `needed` bytes long.
        unsafe {
            GetTokenInformation(
                token.0,
                TokenUser,
                Some(aligned_buf.as_mut_ptr().cast()),
                byte_len,
                &mut needed,
            )
        }
        .ok()?;

        // SAFETY: `GetTokenInformation(TokenUser)` initialized a valid `TOKEN_USER` at the buffer start.
        let token_user = unsafe { &*(aligned_buf.as_ptr().cast::<TOKEN_USER>()) };
        let mut sid_pwstr = PWSTR::null();
        // SAFETY: `token_user.User.Sid` is valid for the lifetime of `aligned_buf`.
        unsafe { ConvertSidToStringSidW(token_user.User.Sid, &mut sid_pwstr) }.ok()?;
        let _sid_guard = LocalMemGuard(HLOCAL(sid_pwstr.0.cast()));
        // SAFETY: `ConvertSidToStringSidW` returns a NUL-terminated UTF-16 string on success.
        unsafe { sid_pwstr.to_string() }.ok()
    }

    pub(super) fn apply_windows_owner_only_dacl(dir: &Path) {
        let Some(sid) = current_user_sid_string() else {
            return;
        };
        let sddl = format!("D:P(A;OICI;FA;;;{sid})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)");
        let sddl_wide: Vec<u16> = OsStr::new(&sddl)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        let mut sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY: `sddl_wide` is NUL-terminated UTF-16; `sd` is freed by `LocalMemGuard`.
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(sddl_wide.as_ptr()),
                SDDL_REVISION_1,
                &mut sd,
                None,
            )
        }
        .is_err()
        {
            return;
        }
        let _sd_guard = LocalMemGuard(HLOCAL(sd.0));

        let mut dacl_present = BOOL(0);
        let mut dacl_ptr: *mut ACL = std::ptr::null_mut();
        let mut dacl_defaulted = BOOL(0);
        // SAFETY: `sd` is a valid security descriptor owned by `_sd_guard`.
        if unsafe {
            GetSecurityDescriptorDacl(sd, &mut dacl_present, &mut dacl_ptr, &mut dacl_defaulted)
        }
        .is_err()
            || !dacl_present.as_bool()
            || dacl_ptr.is_null()
        {
            return;
        }

        let path_wide: Vec<u16> = dir
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: `path_wide` is NUL-terminated UTF-16 and `dacl_ptr` remains valid while `_sd_guard` lives.
        let status = unsafe {
            SetNamedSecurityInfoW(
                PCWSTR(path_wide.as_ptr()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(dacl_ptr.cast_const()),
                None,
            )
        };
        if status != ERROR_SUCCESS {
            tracing::warn!(
                "Could not apply restrictive Windows ACL to '{}' (error {:?})",
                dir.display(),
                status
            );
        }
    }
}

#[cfg(target_os = "windows")]
use win_acl::apply_windows_owner_only_dacl;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_portable_layout_when_flag_is_present() {
        let root = std::env::temp_dir().join(format!(
            "speedia_paths_portable_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create temp dir");

        assert_eq!(SpeediaPaths::resolve_for_exe_dir(&root), None);

        std::fs::write(root.join(PORTABLE_FLAG_FILE), b"").expect("write portable.flag");
        let resolved = SpeediaPaths::resolve_for_exe_dir(&root).expect("portable paths");
        assert!(resolved.portable);
        assert_eq!(resolved.config_dir, root.join("data").join("config"));
        assert_eq!(resolved.cache_dir, root.join("data").join("cache"));
        assert_eq!(resolved.logs_dir, root.join("data").join("logs"));
        assert_eq!(resolved.engines_dir, root.join("data").join("engines"));
        assert_eq!(
            resolved.restore_journal_path(),
            root.join("data").join("config").join("restore.json")
        );
        assert_eq!(
            resolved.profiles_path(),
            root.join("data").join("config").join("profiles.json")
        );
        assert_eq!(
            resolved.bench_cache_path(),
            root.join("data").join("cache").join("bench_cache.json")
        );
        assert_eq!(
            resolved.tuner_checkpoint_path(),
            root.join("data")
                .join("cache")
                .join("tuner_checkpoint.json")
        );

        resolved.ensure_dirs().expect("ensure dirs");
        assert!(resolved.engines_dir.is_dir());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_fails_closed_without_temp_fallback_when_project_dirs_unavailable() {
        let root = std::env::temp_dir().join(format!("speedia_h2_05_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create temp dir");

        // Without portable.flag and without OS ProjectDirs, resolve must return Err (never %TEMP%\speedia).
        let err = SpeediaPaths::resolve_with_sources(Some(&root), None)
            .expect_err("must refuse falling back to %TEMP%\\speedia");
        assert!(
            matches!(err, EngineError::Runtime(_)),
            "expected clear Runtime error, got {err:?}"
        );

        // Regular file occupying config_dir must fail ensure_dirs cleanly.
        let bad_paths = SpeediaPaths::from_base_dir(&root);
        std::fs::write(&bad_paths.config_dir, b"not a dir").expect("write file");
        assert!(bad_paths.ensure_dirs().is_err());

        #[cfg(target_os = "windows")]
        {
            assert!(
                win_acl::current_user_sid_string().is_some_and(|sid| sid.starts_with("S-1-5-")),
                "must resolve current Windows user SID for owner-only DACL"
            );
        }

        let _ = std::fs::remove_dir_all(&root);
    }
}
