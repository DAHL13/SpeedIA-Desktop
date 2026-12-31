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
        self.ensure_dirs_with_warnings().map(|_| ())
    }

    /// Creates all SpeedIA directories and collects non-fatal ACL hardening warnings.
    pub fn ensure_dirs_with_warnings(&self) -> Result<Vec<String>, EngineError> {
        if self.portable
            && let Some(data_root) = self.config_dir.parent()
            && let Ok(meta) = std::fs::symlink_metadata(data_root)
            && (speedia_core::models::is_symlink_or_junction(&meta) || !meta.is_dir())
        {
            return Err(EngineError::VerificationFailed(format!(
                "refusing symlinked or non-directory portable data root '{}'",
                data_root.display()
            )));
        }
        let mut warnings = Vec::new();
        for dir in [
            &self.config_dir,
            &self.cache_dir,
            &self.logs_dir,
            &self.engines_dir,
        ] {
            if let Some(warning) = ensure_dir_secure(dir)? {
                warnings.push(warning);
            }
        }
        Ok(warnings)
    }

    /// Creates all SpeedIA directories using a custom Windows owner-SID resolver (for tests).
    #[cfg(target_os = "windows")]
    pub fn ensure_dirs_with_warnings_using_owner_query<F>(
        &self,
        mut query_owner_sid: F,
    ) -> Result<Vec<String>, EngineError>
    where
        F: FnMut(&Path) -> Result<String, String>,
    {
        let mut warnings = Vec::new();
        for dir in [
            &self.config_dir,
            &self.cache_dir,
            &self.logs_dir,
            &self.engines_dir,
        ] {
            if let Some(warning) =
                ensure_dir_secure_with_owner_query(dir, |path| query_owner_sid(path))?
            {
                warnings.push(warning);
            }
        }
        Ok(warnings)
    }

    /// Path to the persisted managed-engines manifest JSON.
    pub fn installed_manifest_path(&self) -> PathBuf {
        self.config_dir.join("installed_engines.json")
    }

    /// Path to persisted engine settings JSON.
    pub fn engine_settings_path(&self) -> PathBuf {
        self.config_dir.join("engine.json")
    }

    /// Path to ephemeral opt-in local SpeedIA Router session metadata (`engine_session.json`).
    pub fn engine_session_path(&self) -> PathBuf {
        self.config_dir.join("engine_session.json")
    }

    /// Path to the Section 6.4 system restoration journal (`restore.json`).
    pub fn restore_journal_path(&self) -> PathBuf {
        self.config_dir.join("restore.json")
    }

    /// Path to persisted tuning profiles JSON (`profiles.json`).
    pub fn profiles_path(&self) -> PathBuf {
        self.config_dir.join("profiles.json")
    }

    /// Path to shared `speedia-hw-profile` v1 JSON export (`hw_profile.json`, consumed by Web & Router).
    pub fn hw_profile_path(&self) -> PathBuf {
        self.config_dir.join("hw_profile.json")
    }

    /// Path to the owner-only focus-handoff marker consumed by the running desktop window.
    pub fn app_focus_signal_path(&self) -> PathBuf {
        self.cache_dir.join("app_focus.signal")
    }

    /// Path to persisted autotuner benchmark cache (`bench_cache.json`).
    pub fn bench_cache_path(&self) -> PathBuf {
        self.cache_dir.join("bench_cache.json")
    }

    /// Path to persisted model explorer metadata scan cache (`model_scan_cache.json`).
    pub fn model_scan_cache_path(&self) -> PathBuf {
        self.cache_dir.join("model_scan_cache.json")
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

/// Checks in strictly read-only mode whether `dir` looks like an existing local SpeedIA Router
/// configuration directory (never follows symlinks/junctions and never creates or writes files).
pub fn detect_local_router_in_dir(dir: &Path) -> bool {
    if let Some(parent) = dir.parent()
        && !parent.as_os_str().is_empty()
        && let Ok(parent_meta) = std::fs::symlink_metadata(parent)
        && speedia_core::models::is_symlink_or_junction(&parent_meta)
    {
        return false;
    }
    let Ok(meta) = std::fs::symlink_metadata(dir) else {
        return false;
    };
    !speedia_core::models::is_symlink_or_junction(&meta) && meta.is_dir()
}

/// Checks in strictly read-only mode whether SpeedIA Router is installed for the current OS user.
///
/// Queries `ProjectDirs::from("io.github.dahl13", "SpeedIA", "SpeedIA-Router").config_local_dir()`
/// without creating, modifying, or following symlinks/junctions.
pub fn detect_local_router_installed() -> bool {
    let Some(proj) = ProjectDirs::from("io.github.dahl13", "SpeedIA", "SpeedIA-Router") else {
        return false;
    };
    detect_local_router_in_dir(proj.config_local_dir())
}

/// Persists a privacy-preserving `speedia-hw-profile` v1 JSON export to `paths.hw_profile_path()`.
pub fn save_hw_profile(
    paths: &SpeediaPaths,
    hw: &speedia_core::hardware::HardwareFingerprint,
) -> Result<speedia_core::hw_profile::HwProfileV1, EngineError> {
    let profile = speedia_core::hw_profile::HwProfileV1::from_hardware(hw)
        .map_err(|err| EngineError::InvalidConfig(err.to_string()))?;
    let json = profile
        .to_json_pretty()
        .map_err(|err| EngineError::InvalidConfig(err.to_string()))?;
    speedia_core::write_atomic_unique(&paths.hw_profile_path(), format!("{json}\n").as_bytes())
        .map_err(|err| EngineError::Runtime(format!("failed to save hw_profile.json: {err}")))?;
    Ok(profile)
}

static WRITE_PROBE_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Verifies that the current process can create and remove files inside `dir`.
fn verify_dir_writable(dir: &Path) -> Result<(), EngineError> {
    let pid = std::process::id();
    for _ in 0..8 {
        let seq = WRITE_PROBE_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let probe_path = dir.join(format!(".speedia-write-probe.{pid}.{seq}.tmp"));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe_path)
        {
            Ok(file) => {
                drop(file);
                let _ = std::fs::remove_file(&probe_path);
                return Ok(());
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(EngineError::Runtime(format!(
                    "SpeedIA data directory '{}' is not writable: {err}",
                    dir.display()
                )));
            }
        }
    }
    Err(EngineError::Runtime(format!(
        "SpeedIA data directory '{}' could not be verified as writable (probe filename collision)",
        dir.display()
    )))
}

/// Creates `dir` safely (rejecting symlinks, verifying writability, and applying owner-only permissions).
pub(crate) fn ensure_dir_secure(dir: &Path) -> Result<Option<String>, EngineError> {
    speedia_core::ensure_private_dir(dir).map_err(|err| match err {
        speedia_core::CoreError::Validation(msg) => EngineError::VerificationFailed(msg),
        other => EngineError::Runtime(other.to_string()),
    })?;
    verify_dir_writable(dir)?;
    restrict_dir_permissions(dir)
}

/// Creates `dir` safely while using an injectable Windows owner-SID resolver (Decision D9 tests).
#[cfg(target_os = "windows")]
pub fn ensure_dir_secure_with_owner_query<F>(
    dir: &Path,
    query_owner_sid: F,
) -> Result<Option<String>, EngineError>
where
    F: FnOnce(&Path) -> Result<String, String>,
{
    speedia_core::ensure_private_dir(dir).map_err(|err| match err {
        speedia_core::CoreError::Validation(msg) => EngineError::VerificationFailed(msg),
        other => EngineError::Runtime(other.to_string()),
    })?;
    verify_dir_writable(dir)?;
    win_acl::apply_windows_owner_only_dacl_with_owner_query(
        dir,
        win_acl::current_user_sid_string(),
        None,
        query_owner_sid,
    )
}

/// Applies restrictive owner-only permissions to a newly created SpeedIA data directory.
pub(crate) fn restrict_dir_permissions(dir: &Path) -> Result<Option<String>, EngineError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(err) = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)) {
            if speedia_core::is_nonfatal_unix_chmod_error(err.kind()) {
                return Ok(Some(format!(
                    "Could not set restrictive permissions (0700) on '{}': {err}. Continuing because the directory is writable (Decision D9 / H5-11).",
                    dir.display()
                )));
            }
            return Err(EngineError::Runtime(format!(
                "failed to set restrictive permissions on '{}': {err}",
                dir.display()
            )));
        }
        Ok(None)
    }

    #[cfg(target_os = "windows")]
    {
        apply_windows_owner_only_dacl(dir)
    }

    #[cfg(not(any(unix, target_os = "windows")))]
    {
        let _ = dir;
        Ok(None)
    }
}

/// Applies restrictive owner-only permissions (`0o600` on Unix) to a state or log file.
pub fn restrict_file_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(err) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)) {
            tracing::warn!(
                "Could not set restrictive permissions on '{}': {err}",
                path.display()
            );
        }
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

    use crate::EngineError;
    use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        GetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT, SetNamedSecurityInfoW,
    };
    use windows::Win32::Security::{
        ACL, DACL_SECURITY_INFORMATION, GetSecurityDescriptorControl, GetSecurityDescriptorDacl,
        GetTokenInformation, OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR, PSID, SE_DACL_PROTECTED, TOKEN_QUERY, TOKEN_USER, TokenUser,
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

    pub(super) fn is_trusted_windows_owner_sid(owner_sid: &str, current_user_sid: &str) -> bool {
        owner_sid.eq_ignore_ascii_case(current_user_sid)
            || owner_sid.eq_ignore_ascii_case("S-1-5-18")
            || owner_sid.eq_ignore_ascii_case("S-1-5-32-544")
    }

    fn query_windows_dir_owner_sid(path_wide: &[u16], dir: &Path) -> Result<String, String> {
        let mut owner_psid = PSID::default();
        let mut sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY: `path_wide` is NUL-terminated UTF-16; `sd` is released via `LocalMemGuard`.
        let status = unsafe {
            GetNamedSecurityInfoW(
                PCWSTR(path_wide.as_ptr()),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION,
                Some(&mut owner_psid),
                None,
                None,
                None,
                &mut sd,
            )
        };
        let _sd_guard = LocalMemGuard(HLOCAL(sd.0));
        if status != ERROR_SUCCESS {
            return Err(format!(
                "Could not verify Windows owner for '{}' ({status:?}); skipping owner-only ACL update.",
                dir.display()
            ));
        }
        if owner_psid.is_invalid() {
            return Err(format!(
                "Windows returned an invalid owner SID for '{}'; skipping owner-only ACL update.",
                dir.display()
            ));
        }
        let mut sid_pwstr = PWSTR::null();
        // SAFETY: `owner_psid` points inside `sd`, which stays valid while `_sd_guard` lives.
        if let Err(err) = unsafe { ConvertSidToStringSidW(owner_psid, &mut sid_pwstr) } {
            return Err(format!(
                "Could not convert Windows owner SID for '{}': {err}",
                dir.display()
            ));
        }
        let _sid_guard = LocalMemGuard(HLOCAL(sid_pwstr.0.cast()));
        // SAFETY: `ConvertSidToStringSidW` returns a NUL-terminated UTF-16 string on success.
        unsafe { sid_pwstr.to_string() }.map_err(|err| {
            format!(
                "Could not decode Windows owner SID for '{}': {err}",
                dir.display()
            )
        })
    }

    /// Checks whether the directory owner SID is trusted. Under Decision D9, an unexpected owner
    /// is reported as a non-fatal warning (with directory path and owner SID) rather than aborting
    /// startup, and the existing DACL is left untouched.
    fn verify_windows_dir_owner_with_query<F>(
        dir: &Path,
        expected_user_sid: &str,
        query_owner_sid: F,
    ) -> Option<String>
    where
        F: FnOnce(&Path) -> Result<String, String>,
    {
        let owner_sid = match query_owner_sid(dir) {
            Ok(sid) => sid,
            Err(msg) => {
                tracing::warn!("{msg}");
                return Some(msg);
            }
        };
        if !is_trusted_windows_owner_sid(&owner_sid, expected_user_sid) {
            let msg = format!(
                "SpeedIA data directory '{}' is owned by unexpected Windows SID '{owner_sid}' (expected '{expected_user_sid}'); skipping owner-only ACL update.",
                dir.display()
            );
            tracing::warn!("{msg}");
            return Some(msg);
        }
        None
    }

    pub(super) fn apply_windows_owner_only_dacl_with_owner_query<F>(
        dir: &Path,
        user_sid: Option<&str>,
        custom_sddl: Option<&str>,
        query_owner_sid: F,
    ) -> Result<Option<String>, EngineError>
    where
        F: FnOnce(&Path) -> Result<String, String>,
    {
        let Some(sid) = user_sid else {
            let msg = format!(
                "Could not resolve current Windows user SID for '{}'; restrictive ACL was not applied.",
                dir.display()
            );
            tracing::warn!("{msg}");
            return Ok(Some(msg));
        };

        let path_wide: Vec<u16> = dir
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        if let Some(warning) = verify_windows_dir_owner_with_query(dir, sid, query_owner_sid) {
            return Ok(Some(warning));
        }

        let sddl_owned;
        let sddl = match custom_sddl {
            Some(override_sddl) => override_sddl,
            None => {
                sddl_owned = format!("D:P(A;OICI;FA;;;{sid})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)");
                &sddl_owned
            }
        };
        let sddl_wide: Vec<u16> = OsStr::new(sddl)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        let mut sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY: `sddl_wide` is NUL-terminated UTF-16; `sd` is freed by `LocalMemGuard`.
        if let Err(err) = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(sddl_wide.as_ptr()),
                SDDL_REVISION_1,
                &mut sd,
                None,
            )
        } {
            let msg = format!(
                "Could not build owner-only Windows security descriptor for '{}': {err}",
                dir.display()
            );
            tracing::warn!("{msg}");
            return Ok(Some(msg));
        }
        let _sd_guard = LocalMemGuard(HLOCAL(sd.0));

        let mut dacl_present = BOOL(0);
        let mut dacl_ptr: *mut ACL = std::ptr::null_mut();
        let mut dacl_defaulted = BOOL(0);
        // SAFETY: `sd` is a valid security descriptor owned by `_sd_guard`.
        if let Err(err) = unsafe {
            GetSecurityDescriptorDacl(sd, &mut dacl_present, &mut dacl_ptr, &mut dacl_defaulted)
        } {
            let msg = format!(
                "Could not extract Windows DACL for '{}': {err}",
                dir.display()
            );
            tracing::warn!("{msg}");
            return Ok(Some(msg));
        }
        if !dacl_present.as_bool() || dacl_ptr.is_null() {
            let msg = format!(
                "Built Windows security descriptor for '{}' did not contain a valid DACL.",
                dir.display()
            );
            tracing::warn!("{msg}");
            return Ok(Some(msg));
        }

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
            let msg = format!(
                "Could not apply restrictive Windows ACL to '{}' (error {:?})",
                dir.display(),
                status
            );
            tracing::warn!("{msg}");
            return Ok(Some(msg));
        }
        Ok(None)
    }

    pub(super) fn apply_windows_owner_only_dacl_with_sddl(
        dir: &Path,
        user_sid: Option<&str>,
        custom_sddl: Option<&str>,
    ) -> Result<Option<String>, EngineError> {
        let path_wide: Vec<u16> = dir
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        apply_windows_owner_only_dacl_with_owner_query(dir, user_sid, custom_sddl, |d| {
            query_windows_dir_owner_sid(&path_wide, d)
        })
    }

    pub(super) fn apply_windows_owner_only_dacl(dir: &Path) -> Result<Option<String>, EngineError> {
        apply_windows_owner_only_dacl_with_sddl(dir, current_user_sid_string(), None)
    }

    pub fn has_protected_windows_dacl(dir: &Path) -> Result<bool, String> {
        let path_wide: Vec<u16> = dir
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY: `path_wide` is NUL-terminated UTF-16; `sd` is released via `LocalMemGuard`.
        let status = unsafe {
            GetNamedSecurityInfoW(
                PCWSTR(path_wide.as_ptr()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                None,
                None,
                &mut sd,
            )
        };
        let _sd_guard = LocalMemGuard(HLOCAL(sd.0));
        if status != ERROR_SUCCESS {
            return Err(format!("GetNamedSecurityInfoW failed: {status:?}"));
        }
        let mut control = 0_u16;
        let mut revision = 0_u32;
        // SAFETY: `sd` is valid while `_sd_guard` lives.
        unsafe { GetSecurityDescriptorControl(sd, &mut control, &mut revision) }
            .map_err(|err| format!("GetSecurityDescriptorControl failed: {err}"))?;
        Ok((control & SE_DACL_PROTECTED.0) != 0)
    }
}

#[cfg(target_os = "windows")]
use win_acl::apply_windows_owner_only_dacl;

#[cfg(target_os = "windows")]
pub use win_acl::has_protected_windows_dacl;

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

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_dacl_verifies_prior_owner_and_never_silences_failures() {
        let current_sid = win_acl::current_user_sid_string().expect("current user SID");
        assert!(win_acl::is_trusted_windows_owner_sid(
            current_sid,
            current_sid
        ));
        assert!(win_acl::is_trusted_windows_owner_sid(
            "S-1-5-18",
            current_sid
        ));
        assert!(win_acl::is_trusted_windows_owner_sid(
            "S-1-5-32-544",
            current_sid
        ));
        assert!(!win_acl::is_trusted_windows_owner_sid(
            "S-1-5-21-999-999-999-1002",
            current_sid
        ));
        assert!(!win_acl::is_trusted_windows_owner_sid(
            "S-1-1-0",
            current_sid
        ));

        let root = std::env::temp_dir().join(format!("speedia_v11_dacl_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);

        let missing_dir = root.join("does_not_exist");
        let missing_warning =
            win_acl::apply_windows_owner_only_dacl_with_sddl(&missing_dir, Some(current_sid), None)
                .expect("missing directory returns warning instead of panicking")
                .expect("missing directory must report non-silent warning");
        assert!(
            missing_warning.contains("owner"),
            "unexpected warning: {missing_warning}"
        );

        let warnings = paths.ensure_dirs_with_warnings().expect("ensure dirs");
        assert!(
            warnings.is_empty(),
            "unexpected ACL warnings on local temp dir: {warnings:?}"
        );
        assert!(
            has_protected_windows_dacl(&paths.config_dir).expect("inspect config_dir DACL"),
            "config_dir must have SE_DACL_PROTECTED after ensure_dirs"
        );

        let no_sid_warning =
            win_acl::apply_windows_owner_only_dacl_with_sddl(&paths.config_dir, None, None)
                .expect("missing SID returns warning instead of failing silently")
                .expect("missing SID must surface warning");
        assert!(no_sid_warning.contains("SID"));

        let bad_sddl_warning = win_acl::apply_windows_owner_only_dacl_with_sddl(
            &paths.config_dir,
            Some(current_sid),
            Some("INVALID_SDDL"),
        )
        .expect("invalid SDDL returns warning instead of silencing")
        .expect("invalid SDDL must surface warning");
        assert!(bad_sddl_warning.contains("security descriptor"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn unexpected_windows_owner_returns_warning_without_failing_or_modifying_dacl() {
        let current_sid = win_acl::current_user_sid_string().expect("current user SID");
        let root = std::env::temp_dir().join(format!("speedia_w01_owner_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("portable_config");
        std::fs::create_dir_all(&dir).expect("create dir");

        let foreign_sid = "S-1-5-21-1111111111-2222222222-3333333333-1002";
        let warning = ensure_dir_secure_with_owner_query(&dir, |_| Ok(foreign_sid.to_owned()))
            .expect("Decision D9: unexpected owner must return Ok(Some(warning)), not Err")
            .expect("unexpected owner must produce a warning");
        assert!(
            warning.contains(&dir.display().to_string()),
            "warning must include directory path: {warning}"
        );
        assert!(
            warning.contains(foreign_sid),
            "warning must include unexpected owner SID: {warning}"
        );
        assert!(
            !has_protected_windows_dacl(&dir).expect("inspect DACL"),
            "DACL must not be overwritten when directory owner does not match"
        );

        // When owner matches a trusted SID, restrictive DACL is still applied cleanly.
        let ok_warning = ensure_dir_secure_with_owner_query(&dir, |_| Ok(current_sid.to_owned()))
            .expect("trusted owner succeeds");
        assert!(ok_warning.is_none(), "unexpected warning: {ok_warning:?}");
        assert!(
            has_protected_windows_dacl(&dir).expect("inspect DACL after trusted check"),
            "trusted owner must still receive SE_DACL_PROTECTED owner-only ACL"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn unwritable_windows_directory_returns_fatal_error_with_path() {
        let current_sid = win_acl::current_user_sid_string().expect("current user SID");
        let root =
            std::env::temp_dir().join(format!("speedia_w01_unwritable_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("readonly_config");
        std::fs::create_dir_all(&dir).expect("create dir");

        // Deny FILE_ADD_FILE (0x2) for current user while keeping WRITE_DAC/DELETE via FA allow
        // so cleanup can restore full permissions reliably without elevation.
        let deny_write_sddl = format!(
            "D:P(D;;0x2;;;{current_sid})(A;OICI;FA;;;{current_sid})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"
        );
        let apply_res = win_acl::apply_windows_owner_only_dacl_with_sddl(
            &dir,
            Some(current_sid),
            Some(&deny_write_sddl),
        )
        .expect("apply test deny-write ACL");
        assert!(
            apply_res.is_none(),
            "failed to apply test deny-write ACL: {apply_res:?}"
        );

        let err = ensure_dir_secure(&dir)
            .expect_err("unwritable directory must fail fatally with a clear error");

        // Restore full access before asserting/removing so cleanup always succeeds.
        let _ = win_acl::apply_windows_owner_only_dacl_with_sddl(&dir, Some(current_sid), None);
        let _ = std::fs::remove_dir_all(&root);

        let msg = err.to_string();
        assert!(
            msg.contains(&dir.display().to_string()) && msg.contains("not writable"),
            "fatal error must include directory path and writability cause, got: {msg}"
        );
    }

    #[test]
    fn engine_session_path_and_read_only_local_router_detection() {
        let root =
            std::env::temp_dir().join(format!("speedia_router_detect_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        assert_eq!(
            paths.engine_session_path(),
            paths.config_dir.join("engine_session.json")
        );

        let missing = root.join("SpeedIA-Router").join("config");
        assert!(!detect_local_router_in_dir(&missing));
        assert!(
            !missing.exists(),
            "read-only detection must never create the router directory"
        );

        // Regular file occupying config path -> false.
        let as_file = root.join("router_file");
        std::fs::create_dir_all(&root).expect("create temp root");
        std::fs::write(&as_file, b"not a dir").expect("write file");
        assert!(!detect_local_router_in_dir(&as_file));

        // Fresh empty directory -> true.
        let real_router_dir = root.join("router_real");
        std::fs::create_dir_all(&real_router_dir).expect("create real router dir");
        assert!(detect_local_router_in_dir(&real_router_dir));

        // Directory with router_config.json / node_identity.json -> true.
        std::fs::write(real_router_dir.join("router_config.json"), b"{}").expect("write cfg");
        std::fs::write(real_router_dir.join("node_identity.json"), b"{}").expect("write id");
        assert!(detect_local_router_in_dir(&real_router_dir));

        // Symlink or Windows NTFS junction must be rejected without following.
        #[cfg(unix)]
        {
            let link = root.join("router_symlink");
            if std::os::unix::fs::symlink(&real_router_dir, &link).is_ok() {
                assert!(!detect_local_router_in_dir(&link));
            }
        }
        #[cfg(windows)]
        {
            let junction = root.join("router_junction");
            let status = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&junction)
                .arg(&real_router_dir)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
            if status.is_ok_and(|s| s.success()) {
                assert!(!detect_local_router_in_dir(&junction));
                let _ = std::fs::remove_dir(&junction);
            }
        }

        let _ = std::fs::remove_dir_all(&root);
    }
}
