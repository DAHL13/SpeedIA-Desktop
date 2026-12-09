//! System tray integration for SpeedIA (status, start/stop engine, open window, exit).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use speedia_engine::EngineStatus;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{App, AppHandle, Emitter, Manager, Wry};

use crate::AppEngineState;

pub const TRAY_ICON_ID: &str = "speedia-tray";
pub const TRAY_ID_STATUS: &str = "tray_status";
pub const TRAY_ID_TOGGLE_ENGINE: &str = "tray_toggle_engine";
pub const TRAY_ID_OPEN: &str = "tray_open_window";
pub const TRAY_ID_QUIT: &str = "tray_quit";

/// Supported UI languages for tray menu labels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TrayLanguage {
    #[default]
    En,
    Es,
}

impl TrayLanguage {
    /// Parses an i18n language code (`"es"`, `"es-MX"`, `"en"`, etc.) into [`TrayLanguage`].
    pub fn from_code(code: &str) -> Self {
        if code.trim().to_ascii_lowercase().starts_with("es") {
            Self::Es
        } else {
            Self::En
        }
    }
}

/// Localized menu item labels and tooltip derived from [`TrayLanguage`] and [`EngineStatus`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayLabels {
    pub status_line: String,
    pub toggle_label: String,
    pub open_label: String,
    pub quit_label: String,
    pub tooltip: String,
}

/// Computes localized tray menu labels for the current engine status.
pub fn tray_labels(lang: TrayLanguage, status: &EngineStatus) -> TrayLabels {
    let is_active = matches!(
        status,
        EngineStatus::Starting | EngineStatus::Running { .. } | EngineStatus::Unhealthy { .. }
    );

    match lang {
        TrayLanguage::Es => {
            let status_text = match status {
                EngineStatus::Stopped => "Motor: Detenido".to_owned(),
                EngineStatus::Starting => "Motor: Iniciando...".to_owned(),
                EngineStatus::Running { endpoint, .. } => format!("Motor: Activo ({endpoint})"),
                EngineStatus::Unhealthy { .. } => "Motor: Con fallos".to_owned(),
                EngineStatus::Failed { .. } => "Motor: Error".to_owned(),
            };
            TrayLabels {
                tooltip: format!("SpeedIA — {status_text}"),
                status_line: status_text,
                toggle_label: if is_active {
                    "Detener motor".to_owned()
                } else {
                    "Iniciar motor".to_owned()
                },
                open_label: "Abrir ventana".to_owned(),
                quit_label: "Salir de SpeedIA".to_owned(),
            }
        }
        TrayLanguage::En => {
            let status_text = match status {
                EngineStatus::Stopped => "Engine: Stopped".to_owned(),
                EngineStatus::Starting => "Engine: Starting...".to_owned(),
                EngineStatus::Running { endpoint, .. } => format!("Engine: Running ({endpoint})"),
                EngineStatus::Unhealthy { .. } => "Engine: Unhealthy".to_owned(),
                EngineStatus::Failed { .. } => "Engine: Failed".to_owned(),
            };
            TrayLabels {
                tooltip: format!("SpeedIA — {status_text}"),
                status_line: status_text,
                toggle_label: if is_active {
                    "Stop Engine".to_owned()
                } else {
                    "Start Engine".to_owned()
                },
                open_label: "Open Window".to_owned(),
                quit_label: "Quit SpeedIA".to_owned(),
            }
        }
    }
}

/// Thread-safe handle to the SpeedIA system tray icon and its dynamic menu items.
///
/// Important: [`TrayController::sync`] calls Tauri menu/tray setters that internally dispatch
/// to the main thread (`run_on_main_thread` + `rx.recv()`). Always invoke `sync` from a
/// background thread and never while holding locks on the main thread during shutdown.
#[derive(Clone)]
pub struct TrayController {
    tray: TrayIcon<Wry>,
    status_item: MenuItem<Wry>,
    toggle_item: MenuItem<Wry>,
    open_item: MenuItem<Wry>,
    quit_item: MenuItem<Wry>,
    language: Arc<Mutex<TrayLanguage>>,
    exiting: Arc<AtomicBool>,
}

impl TrayController {
    /// Updates the tray language and synchronizes labels immediately on a background task.
    pub fn set_language(&self, lang: TrayLanguage, current_status: EngineStatus) {
        if let Ok(mut guard) = self.language.lock() {
            *guard = lang;
        }
        let controller = self.clone();
        tauri::async_runtime::spawn_blocking(move || {
            controller.sync(&current_status);
        });
    }

    /// Synchronizes tray menu labels and tooltip to `status`. Must be called off the main thread.
    pub fn sync(&self, status: &EngineStatus) {
        if self.exiting.load(Ordering::SeqCst) {
            return;
        }
        let lang = self.language.lock().map(|g| *g).unwrap_or_default();
        let labels = tray_labels(lang, status);

        if self.exiting.load(Ordering::SeqCst) {
            return;
        }
        let _ = self.status_item.set_text(&labels.status_line);
        let _ = self.toggle_item.set_text(&labels.toggle_label);
        let _ = self.open_item.set_text(&labels.open_label);
        let _ = self.quit_item.set_text(&labels.quit_label);
        let _ = self.tray.set_tooltip(Some(&labels.tooltip));
    }
}

/// Shows, unminimizes, and focuses the main SpeedIA window.
pub fn show_main_window(app: &AppHandle<Wry>) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

/// Initializes the desktop system tray icon and menu handlers.
pub fn setup_tray(app: &App, exiting: Arc<AtomicBool>) -> tauri::Result<TrayController> {
    let initial = tray_labels(TrayLanguage::En, &EngineStatus::Stopped);

    let status_item = MenuItem::with_id(
        app,
        TRAY_ID_STATUS,
        &initial.status_line,
        false,
        None::<&str>,
    )?;
    let sep1 = PredefinedMenuItem::separator(app)?;
    let toggle_item = MenuItem::with_id(
        app,
        TRAY_ID_TOGGLE_ENGINE,
        &initial.toggle_label,
        true,
        None::<&str>,
    )?;
    let open_item = MenuItem::with_id(app, TRAY_ID_OPEN, &initial.open_label, true, None::<&str>)?;
    let sep2 = PredefinedMenuItem::separator(app)?;
    let quit_item = MenuItem::with_id(app, TRAY_ID_QUIT, &initial.quit_label, true, None::<&str>)?;

    let menu = Menu::with_items(
        app,
        &[
            &status_item,
            &sep1,
            &toggle_item,
            &open_item,
            &sep2,
            &quit_item,
        ],
    )?;

    let mut builder = TrayIconBuilder::with_id(TRAY_ICON_ID)
        .menu(&menu)
        .tooltip(&initial.tooltip)
        .show_menu_on_left_click(false)
        .on_tray_icon_event(|tray, event| match event {
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            }
            | TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            } => {
                show_main_window(tray.app_handle());
            }
            _ => {}
        })
        .on_menu_event(|app, event| match event.id().as_ref() {
            TRAY_ID_OPEN => {
                show_main_window(app);
            }
            TRAY_ID_TOGGLE_ENGINE => {
                let handle = app.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    let state = handle.state::<AppEngineState>();
                    let status = state.manager.snapshot().status;
                    let is_active = matches!(
                        status,
                        EngineStatus::Starting
                            | EngineStatus::Running { .. }
                            | EngineStatus::Unhealthy { .. }
                    );
                    if is_active {
                        let _ = state.manager.stop();
                    } else if state.manager.restart().is_err() {
                        show_main_window(&handle);
                        let _ = handle.emit("tray://start-requested", ());
                    }
                    let _ = handle.emit("system://safety-updated", state.system_guard.snapshot());
                });
            }
            TRAY_ID_QUIT => {
                let handle = app.clone();
                let state = handle.state::<AppEngineState>();
                state.exiting.store(true, Ordering::SeqCst);
                tauri::async_runtime::spawn_blocking(move || {
                    let state = handle.state::<AppEngineState>();
                    let _ = state.manager.stop();
                    let _ = state.system_guard.restore_all();
                    handle.exit(0);
                });
            }
            _ => {}
        });

    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }

    let tray = builder.build(app)?;

    Ok(TrayController {
        tray,
        status_item,
        toggle_item,
        open_item,
        quit_item,
        language: Arc::new(Mutex::new(TrayLanguage::En)),
        exiting,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_labels_localize_english_and_spanish_states() {
        let stopped_en = tray_labels(TrayLanguage::En, &EngineStatus::Stopped);
        assert_eq!(stopped_en.status_line, "Engine: Stopped");
        assert_eq!(stopped_en.toggle_label, "Start Engine");
        assert_eq!(stopped_en.open_label, "Open Window");
        assert_eq!(stopped_en.quit_label, "Quit SpeedIA");

        let running = EngineStatus::Running {
            pid: Some(1234),
            endpoint: "http://127.0.0.1:8080".to_owned(),
        };
        let running_es = tray_labels(TrayLanguage::Es, &running);
        assert_eq!(
            running_es.status_line,
            "Motor: Activo (http://127.0.0.1:8080)"
        );
        assert_eq!(running_es.toggle_label, "Detener motor");
        assert_eq!(running_es.open_label, "Abrir ventana");
        assert_eq!(running_es.quit_label, "Salir de SpeedIA");
        assert!(running_es.tooltip.contains("SpeedIA"));

        assert_eq!(TrayLanguage::from_code("es-MX"), TrayLanguage::Es);
        assert_eq!(TrayLanguage::from_code("en-US"), TrayLanguage::En);
    }
}
