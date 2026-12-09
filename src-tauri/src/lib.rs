//! Tauri desktop application entry point and IPC commands for SpeedIA.

use serde::Serialize;
use speedia_core::{APP_NAME, APP_VERSION};
use speedia_platform::current_platform;

/// Basic runtime metadata returned to the frontend UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AppInfo {
    pub name: String,
    pub version: String,
    pub platform: String,
    pub platform_supported: bool,
}

/// Builds the current [`AppInfo`] snapshot from core constants and platform state.
pub fn build_app_info() -> AppInfo {
    let platform = current_platform();
    AppInfo {
        name: APP_NAME.to_owned(),
        version: APP_VERSION.to_owned(),
        platform: platform.name().to_owned(),
        platform_supported: platform.is_supported(),
    }
}

#[tauri::command]
fn get_app_info() -> AppInfo {
    build_app_info()
}

/// Launches the SpeedIA Tauri desktop runtime.
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .try_init();

    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![get_app_info])
        .run(tauri::generate_context!())
        .expect("error while running SpeedIA");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_info_matches_core_and_platform() {
        let info = build_app_info();
        assert_eq!(info.name, "SpeedIA");
        assert!(!info.version.is_empty());
        assert!(!info.platform.is_empty());
    }
}
