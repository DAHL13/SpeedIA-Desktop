//! System tray integration for SpeedIA (status, active profile switch, start/stop engine, open window, exit).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use speedia_core::profile::{
    BUILTIN_PROFILE_FAST_ID, BUILTIN_PROFILE_LIGHTWEIGHT_ID, BUILTIN_PROFILE_LONG_CONTEXT_ID,
};
use speedia_engine::EngineStatus;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{App, AppHandle, Emitter, Manager, Wry};

use crate::AppEngineState;

pub const TRAY_ICON_ID: &str = "speedia-tray";
pub const TRAY_ID_STATUS: &str = "tray_status";
pub const TRAY_ID_ACTIVE_PROFILE: &str = "tray_active_profile";
pub const TRAY_ID_POWER_PLAN: &str = "tray_power_plan";
pub const TRAY_ID_PROFILES_SUBMENU: &str = "tray_profiles_submenu";
pub const TRAY_PROFILE_PREFIX: &str = "tray_profile:";
pub const TRAY_ID_TOGGLE_ENGINE: &str = "tray_toggle_engine";
pub const TRAY_ID_OPEN: &str = "tray_open_window";
pub const TRAY_ID_QUIT: &str = "tray_quit";

/// Profile summary rendered in the system tray quick-switch submenu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayProfileEntry {
    pub id: String,
    pub name: String,
    pub builtin: bool,
}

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

/// Returns the localized display name for built-in profiles, or the custom profile name verbatim.
pub fn localized_profile_name(lang: TrayLanguage, entry: &TrayProfileEntry) -> String {
    if !entry.builtin {
        return entry.name.clone();
    }
    match (lang, entry.id.as_str()) {
        (TrayLanguage::Es, BUILTIN_PROFILE_FAST_ID) => "Rápido".to_owned(),
        (TrayLanguage::Es, BUILTIN_PROFILE_LONG_CONTEXT_ID) => "Contexto largo".to_owned(),
        (TrayLanguage::Es, BUILTIN_PROFILE_LIGHTWEIGHT_ID) => "Ligero".to_owned(),
        (TrayLanguage::En, BUILTIN_PROFILE_FAST_ID) => "Fast".to_owned(),
        (TrayLanguage::En, BUILTIN_PROFILE_LONG_CONTEXT_ID) => "Long Context".to_owned(),
        (TrayLanguage::En, BUILTIN_PROFILE_LIGHTWEIGHT_ID) => "Lightweight".to_owned(),
        _ => entry.name.clone(),
    }
}

/// Extracts the profile ID from a tray submenu item ID (`tray_profile:<id>`).
pub fn parse_tray_profile_id(menu_id: &str) -> Option<&str> {
    menu_id.strip_prefix(TRAY_PROFILE_PREFIX)
}

/// Localized menu item labels and tooltip derived from [`TrayLanguage`], [`EngineStatus`],
/// the currently active profile name, and whether SpeedIA modified the Windows power plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayLabels {
    pub status_line: String,
    pub active_profile_line: String,
    pub power_plan_line: String,
    pub profiles_submenu_label: String,
    pub toggle_label: String,
    pub open_label: String,
    pub quit_label: String,
    pub tooltip: String,
}

/// Truncates a tray tooltip safely to at most `max_chars` Unicode scalar values so Windows
/// `NOTIFYICONDATAW.szTip` (128 UTF-16 code units incl. NUL) never overflows or clips abruptly.
fn truncate_tooltip(text: String, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text;
    }
    let keep = max_chars.saturating_sub(1);
    let mut out: String = text.chars().take(keep).collect();
    out.push('…');
    out
}

/// Computes localized tray menu labels for the current engine status, active profile, and
/// active power-plan modification state (Decision D1).
pub fn tray_labels(
    lang: TrayLanguage,
    status: &EngineStatus,
    active_profile_label: &str,
    modified_power_plan: Option<&str>,
) -> TrayLabels {
    let is_active = matches!(
        status,
        EngineStatus::Starting | EngineStatus::Running { .. } | EngineStatus::Unhealthy { .. }
    );
    let modified_plan = modified_power_plan
        .map(str::trim)
        .filter(|name| !name.is_empty());

    match lang {
        TrayLanguage::Es => {
            let status_text = match status {
                EngineStatus::Stopped => "Motor: Detenido".to_owned(),
                EngineStatus::Starting => "Motor: Iniciando...".to_owned(),
                EngineStatus::Running { endpoint, .. } => format!("Motor: Activo ({endpoint})"),
                EngineStatus::Unhealthy { .. } => "Motor: Con fallos".to_owned(),
                EngineStatus::Failed { .. } => "Motor: Error".to_owned(),
            };
            let active_profile_line = format!("Perfil: {active_profile_label}");
            let power_plan_line = match modified_plan {
                Some(plan) => {
                    format!("Plan de energía: {plan} (modificado — se restaura al detener/salir)")
                }
                None => "Plan de energía: Sin cambios".to_owned(),
            };
            let raw_tooltip = match modified_plan {
                Some(plan) => {
                    format!(
                        "SpeedIA — {status_text} · {active_profile_line} · Plan modificado: {plan}"
                    )
                }
                None => format!("SpeedIA — {status_text} · {active_profile_line}"),
            };
            TrayLabels {
                tooltip: truncate_tooltip(raw_tooltip, 120),
                status_line: status_text,
                active_profile_line,
                power_plan_line,
                profiles_submenu_label: "Cambiar perfil".to_owned(),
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
            let active_profile_line = format!("Profile: {active_profile_label}");
            let power_plan_line = match modified_plan {
                Some(plan) => format!("Power plan: {plan} (modified — restores on stop/quit)"),
                None => "Power plan: Unchanged".to_owned(),
            };
            let raw_tooltip = match modified_plan {
                Some(plan) => {
                    format!(
                        "SpeedIA — {status_text} · {active_profile_line} · Power plan modified: {plan}"
                    )
                }
                None => format!("SpeedIA — {status_text} · {active_profile_line}"),
            };
            TrayLabels {
                tooltip: truncate_tooltip(raw_tooltip, 120),
                status_line: status_text,
                active_profile_line,
                power_plan_line,
                profiles_submenu_label: "Switch Profile".to_owned(),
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
/// Important: [`TrayController::sync_state`] calls Tauri menu/tray setters that internally dispatch
/// to the main thread (`run_on_main_thread` + `rx.recv()`). Always invoke `sync_state` from a
/// background thread and never while holding locks on the main thread during shutdown.
#[derive(Clone)]
pub struct TrayController {
    app_handle: AppHandle<Wry>,
    tray: TrayIcon<Wry>,
    status_item: MenuItem<Wry>,
    active_profile_item: MenuItem<Wry>,
    power_plan_item: MenuItem<Wry>,
    profiles_submenu: Submenu<Wry>,
    toggle_item: MenuItem<Wry>,
    open_item: MenuItem<Wry>,
    quit_item: MenuItem<Wry>,
    language: Arc<Mutex<TrayLanguage>>,
    active_profile_id: Arc<Mutex<String>>,
    profiles: Arc<Mutex<Vec<TrayProfileEntry>>>,
    sync_lock: Arc<Mutex<()>>,
    exiting: Arc<AtomicBool>,
}

impl TrayController {
    /// Updates the tray language and synchronizes labels immediately on a background task.
    pub fn set_language(
        &self,
        lang: TrayLanguage,
        current_status: EngineStatus,
        active_profile_id: Option<String>,
        profiles: Option<Vec<TrayProfileEntry>>,
        modified_power_plan: Option<String>,
    ) {
        if let Ok(mut guard) = self.language.lock() {
            *guard = lang;
        }
        let controller = self.clone();
        tauri::async_runtime::spawn_blocking(move || {
            controller.sync_state(
                &current_status,
                active_profile_id.as_deref(),
                profiles.as_deref(),
                modified_power_plan.as_deref(),
            );
        });
    }

    /// Synchronizes tray menu labels and tooltip to `status` and power-plan state using cached
    /// profile metadata. Must be called off the main thread.
    pub fn sync(&self, status: &EngineStatus, modified_power_plan: Option<&str>) {
        self.sync_state(status, None, None, modified_power_plan);
    }

    /// Synchronizes tray menu labels, active profile indicator, power-plan status, and profile
    /// submenu items. Must be called off the main thread.
    pub fn sync_state(
        &self,
        status: &EngineStatus,
        active_profile_id: Option<&str>,
        profiles: Option<&[TrayProfileEntry]>,
        modified_power_plan: Option<&str>,
    ) {
        if self.exiting.load(Ordering::SeqCst) {
            return;
        }
        let Ok(_sync_guard) = self.sync_lock.lock() else {
            return;
        };
        if self.exiting.load(Ordering::SeqCst) {
            return;
        }
        if let Some(new_active) = active_profile_id
            && let Ok(mut guard) = self.active_profile_id.lock()
        {
            *guard = new_active.to_owned();
        }
        if let Some(new_profiles) = profiles
            && let Ok(mut guard) = self.profiles.lock()
        {
            *guard = new_profiles.to_vec();
        }

        let lang = self.language.lock().map(|g| *g).unwrap_or_default();
        let active_id = self
            .active_profile_id
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| BUILTIN_PROFILE_FAST_ID.to_owned());
        let profile_entries = self
            .profiles
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| default_tray_profiles());

        let active_label = profile_entries
            .iter()
            .find(|p| p.id == active_id)
            .map(|p| localized_profile_name(lang, p))
            .unwrap_or_else(|| active_id.clone());

        let labels = tray_labels(lang, status, &active_label, modified_power_plan);

        if self.exiting.load(Ordering::SeqCst) {
            return;
        }
        let _ = self.status_item.set_text(&labels.status_line);
        let _ = self
            .active_profile_item
            .set_text(&labels.active_profile_line);
        let _ = self.power_plan_item.set_text(&labels.power_plan_line);
        let _ = self
            .profiles_submenu
            .set_text(&labels.profiles_submenu_label);
        let _ = self.toggle_item.set_text(&labels.toggle_label);
        let _ = self.open_item.set_text(&labels.open_label);
        let _ = self.quit_item.set_text(&labels.quit_label);
        let _ = self.tray.set_tooltip(Some(&labels.tooltip));

        while let Ok(Some(_)) = self.profiles_submenu.remove_at(0) {}
        for entry in &profile_entries {
            if self.exiting.load(Ordering::SeqCst) {
                return;
            }
            let item_id = format!("{TRAY_PROFILE_PREFIX}{}", entry.id);
            let item_text = localized_profile_name(lang, entry);
            let checked = entry.id == active_id;
            if let Ok(item) = CheckMenuItem::with_id(
                &self.app_handle,
                item_id,
                item_text,
                true,
                checked,
                None::<&str>,
            ) {
                let _ = self.profiles_submenu.append(&item);
            }
        }
    }
}

fn default_tray_profiles() -> Vec<TrayProfileEntry> {
    vec![
        TrayProfileEntry {
            id: BUILTIN_PROFILE_FAST_ID.to_owned(),
            name: "Fast".to_owned(),
            builtin: true,
        },
        TrayProfileEntry {
            id: BUILTIN_PROFILE_LONG_CONTEXT_ID.to_owned(),
            name: "Long Context".to_owned(),
            builtin: true,
        },
        TrayProfileEntry {
            id: BUILTIN_PROFILE_LIGHTWEIGHT_ID.to_owned(),
            name: "Lightweight".to_owned(),
            builtin: true,
        },
    ]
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
pub fn setup_tray(
    app: &App,
    exiting: Arc<AtomicBool>,
    initial_active_profile_id: String,
    initial_profiles: Vec<TrayProfileEntry>,
) -> tauri::Result<TrayController> {
    let profiles = if initial_profiles.is_empty() {
        default_tray_profiles()
    } else {
        initial_profiles
    };
    let active_label = profiles
        .iter()
        .find(|p| p.id == initial_active_profile_id)
        .map(|p| localized_profile_name(TrayLanguage::En, p))
        .unwrap_or_else(|| initial_active_profile_id.clone());

    let initial = tray_labels(
        TrayLanguage::En,
        &EngineStatus::Stopped,
        &active_label,
        None,
    );

    let status_item = MenuItem::with_id(
        app,
        TRAY_ID_STATUS,
        &initial.status_line,
        false,
        None::<&str>,
    )?;
    let active_profile_item = MenuItem::with_id(
        app,
        TRAY_ID_ACTIVE_PROFILE,
        &initial.active_profile_line,
        false,
        None::<&str>,
    )?;
    let power_plan_item = MenuItem::with_id(
        app,
        TRAY_ID_POWER_PLAN,
        &initial.power_plan_line,
        false,
        None::<&str>,
    )?;
    let sep1 = PredefinedMenuItem::separator(app)?;

    let mut check_items = Vec::with_capacity(profiles.len());
    for entry in &profiles {
        let item = CheckMenuItem::with_id(
            app,
            format!("{TRAY_PROFILE_PREFIX}{}", entry.id),
            localized_profile_name(TrayLanguage::En, entry),
            true,
            entry.id == initial_active_profile_id,
            None::<&str>,
        )?;
        check_items.push(item);
    }
    let item_refs: Vec<&dyn tauri::menu::IsMenuItem<Wry>> = check_items
        .iter()
        .map(|item| item as &dyn tauri::menu::IsMenuItem<Wry>)
        .collect();
    let profiles_submenu = Submenu::with_id_and_items(
        app,
        TRAY_ID_PROFILES_SUBMENU,
        &initial.profiles_submenu_label,
        true,
        &item_refs,
    )?;

    let sep2 = PredefinedMenuItem::separator(app)?;
    let toggle_item = MenuItem::with_id(
        app,
        TRAY_ID_TOGGLE_ENGINE,
        &initial.toggle_label,
        true,
        None::<&str>,
    )?;
    let open_item = MenuItem::with_id(app, TRAY_ID_OPEN, &initial.open_label, true, None::<&str>)?;
    let sep3 = PredefinedMenuItem::separator(app)?;
    let quit_item = MenuItem::with_id(app, TRAY_ID_QUIT, &initial.quit_label, true, None::<&str>)?;

    let menu = Menu::with_items(
        app,
        &[
            &status_item,
            &active_profile_item,
            &power_plan_item,
            &sep1,
            &profiles_submenu,
            &sep2,
            &toggle_item,
            &open_item,
            &sep3,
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
        .on_menu_event(|app, event| {
            let event_id = event.id().as_ref();
            if let Some(profile_id) = parse_tray_profile_id(event_id).map(str::to_owned) {
                let handle = app.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    crate::switch_profile_from_tray(&handle, &profile_id);
                });
                return;
            }

            match event_id {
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
                        } else if state.tuner.is_running() {
                            show_main_window(&handle);
                        } else if state.manager.restart().is_err()
                            && !crate::launch_active_profile_from_tray(&handle)
                        {
                            show_main_window(&handle);
                            let _ = handle.emit("tray://start-requested", ());
                        }
                        let _ =
                            handle.emit("system://safety-updated", state.system_guard.snapshot());
                    });
                }
                TRAY_ID_QUIT => {
                    let handle = app.clone();
                    let state = handle.state::<AppEngineState>();
                    state.exiting.store(true, Ordering::SeqCst);
                    tauri::async_runtime::spawn_blocking(move || {
                        let state = handle.state::<AppEngineState>();
                        state.tuner.cancel();
                        state
                            .tuner
                            .join_with_timeout(std::time::Duration::from_secs(3));
                        let _ = state.manager.stop();
                        let _ = state.system_guard.restore_all();
                        handle.exit(0);
                    });
                }
                _ => {}
            }
        });

    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }

    let tray = builder.build(app)?;

    Ok(TrayController {
        app_handle: app.handle().clone(),
        tray,
        status_item,
        active_profile_item,
        power_plan_item,
        profiles_submenu,
        toggle_item,
        open_item,
        quit_item,
        language: Arc::new(Mutex::new(TrayLanguage::En)),
        active_profile_id: Arc::new(Mutex::new(initial_active_profile_id)),
        profiles: Arc::new(Mutex::new(profiles)),
        sync_lock: Arc::new(Mutex::new(())),
        exiting,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_labels_localize_english_and_spanish_states_and_profiles() {
        let stopped_en = tray_labels(TrayLanguage::En, &EngineStatus::Stopped, "Fast", None);
        assert_eq!(stopped_en.status_line, "Engine: Stopped");
        assert_eq!(stopped_en.active_profile_line, "Profile: Fast");
        assert_eq!(stopped_en.power_plan_line, "Power plan: Unchanged");
        assert_eq!(stopped_en.profiles_submenu_label, "Switch Profile");
        assert_eq!(stopped_en.toggle_label, "Start Engine");
        assert_eq!(stopped_en.open_label, "Open Window");
        assert_eq!(stopped_en.quit_label, "Quit SpeedIA");

        let running = EngineStatus::Running {
            pid: Some(1234),
            endpoint: "http://127.0.0.1:8080".to_owned(),
        };
        let running_es = tray_labels(
            TrayLanguage::Es,
            &running,
            "Contexto largo",
            Some("Alto rendimiento"),
        );
        assert_eq!(
            running_es.status_line,
            "Motor: Activo (http://127.0.0.1:8080)"
        );
        assert_eq!(running_es.active_profile_line, "Perfil: Contexto largo");
        assert!(running_es.power_plan_line.contains("Alto rendimiento"));
        assert!(running_es.power_plan_line.contains("modificado"));
        assert_eq!(running_es.profiles_submenu_label, "Cambiar perfil");
        assert_eq!(running_es.toggle_label, "Detener motor");
        assert_eq!(running_es.open_label, "Abrir ventana");
        assert_eq!(running_es.quit_label, "Salir de SpeedIA");
        assert!(running_es.tooltip.contains("SpeedIA"));
        assert!(running_es.tooltip.contains("Contexto largo"));
        assert!(
            running_es
                .tooltip
                .contains("Plan modificado: Alto rendimiento")
        );
        assert!(running_es.tooltip.chars().count() <= 120);

        let running_en = tray_labels(TrayLanguage::En, &running, "Fast", Some("High performance"));
        assert!(running_en.power_plan_line.contains("High performance"));
        assert!(running_en.power_plan_line.contains("modified"));
        assert!(
            running_en
                .tooltip
                .contains("Power plan modified: High performance")
        );
        assert!(running_en.tooltip.chars().count() <= 120);

        let long_tooltip = tray_labels(
            TrayLanguage::En,
            &running,
            &"VeryLongProfileName".repeat(5),
            Some("Ultimate High Performance Custom Plan Name"),
        );
        assert!(long_tooltip.tooltip.chars().count() <= 120);

        let builtin = TrayProfileEntry {
            id: BUILTIN_PROFILE_LIGHTWEIGHT_ID.to_owned(),
            name: "Lightweight".to_owned(),
            builtin: true,
        };
        assert_eq!(localized_profile_name(TrayLanguage::Es, &builtin), "Ligero");
        assert_eq!(
            localized_profile_name(TrayLanguage::En, &builtin),
            "Lightweight"
        );

        let custom = TrayProfileEntry {
            id: "custom:my-preset".to_owned(),
            name: "My Preset".to_owned(),
            builtin: false,
        };
        assert_eq!(
            localized_profile_name(TrayLanguage::Es, &custom),
            "My Preset"
        );

        assert_eq!(
            parse_tray_profile_id("tray_profile:builtin:fast"),
            Some("builtin:fast")
        );
        assert_eq!(parse_tray_profile_id("tray_quit"), None);

        assert_eq!(TrayLanguage::from_code("es-MX"), TrayLanguage::Es);
        assert_eq!(TrayLanguage::from_code("en-US"), TrayLanguage::En);
    }
}
