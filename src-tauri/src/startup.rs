use std::sync::Arc;

use speedia_engine::{EngineError, SpeediaPaths};
use speedia_platform::Platform;

use crate::state::AppEngineState;

pub(crate) fn show_fatal_startup_error(title: &str, message: &str) {
    tracing::error!("{title}: {message}");
    eprintln!("{title}: {message}");

    // Note (H5-11): On Linux/macOS there is currently no pre-window native modal dialog without
    // adding a new dependency or invoking `osascript`; fatal startup errors are logged to tracing
    // and stderr. Tracked in `docs/audit/BACKLOG_AUDITORIA.md`.
    #[cfg(target_os = "windows")]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::UI::WindowsAndMessaging::{
            MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MessageBoxW,
        };
        use windows::core::PCWSTR;

        let title_wide: Vec<u16> = OsStr::new(title)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let body_wide: Vec<u16> = OsStr::new(message)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: `title_wide` and `body_wide` are NUL-terminated UTF-16 buffers valid for the duration of the modal dialog.
        unsafe {
            let _ = MessageBoxW(
                None,
                PCWSTR(body_wide.as_ptr()),
                PCWSTR(title_wide.as_ptr()),
                MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
            );
        }
    }
}

pub(crate) fn prepare_startup_state_with_hooks<FResolve, FEnsure, FNotify>(
    resolve_paths: FResolve,
    ensure_dirs_with_warnings: FEnsure,
    platform: Arc<dyn Platform>,
    mut notify_fatal: FNotify,
) -> Option<AppEngineState>
where
    FResolve: FnOnce() -> Result<SpeediaPaths, EngineError>,
    FEnsure: FnOnce(&SpeediaPaths) -> Result<Vec<String>, EngineError>,
    FNotify: FnMut(&str, &str),
{
    let paths = match resolve_paths() {
        Ok(paths) => paths,
        Err(err) => {
            let msg =
                format!("SpeedIA could not locate a safe per-user data directory.\n\nCause: {err}");
            notify_fatal("SpeedIA — Startup Error", &msg);
            return None;
        }
    };
    let dir_warnings = match ensure_dirs_with_warnings(&paths) {
        Ok(warnings) => warnings,
        Err(err) => {
            let msg =
                format!("SpeedIA could not create or write to its data directory.\n\nCause: {err}");
            notify_fatal("SpeedIA — Startup Error", &msg);
            return None;
        }
    };
    cleanup_orphaned_engine_session_file(&paths);
    Some(AppEngineState::with_platform_and_dir_warnings(
        paths,
        platform,
        dir_warnings,
    ))
}

fn cleanup_orphaned_engine_session_file(paths: &SpeediaPaths) {
    match speedia_platform::InstanceLock::try_acquire(&paths.config_dir) {
        Ok(lock) => {
            if let Err(err) = speedia_engine::remove_engine_session_file(paths) {
                tracing::warn!("Could not clean up orphaned engine_session.json: {err}");
            }
            drop(lock);
        }
        Err(speedia_platform::PlatformError::InstanceAlreadyRunning(_)) => {
            // Leave engine_session.json untouched when another Desktop or CLI instance holds the engine lock.
        }
        Err(err) => {
            tracing::warn!(
                "Could not probe engine lock during startup session cleanup; continuing: {err}"
            );
        }
    }
}
