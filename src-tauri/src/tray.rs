use std::sync::Mutex;
#[cfg(windows)]
use std::thread;
#[cfg(windows)]
use std::time::Duration;

use tauri::menu::{CheckMenuItem, MenuBuilder, MenuItem, PredefinedMenuItem, SubmenuBuilder};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Wry};
use tauri_plugin_autostart::ManagerExt;

use crate::state::AppCore;
use crate::{report, updater, windowing, zoom};

const TRAY_ID: &str = "muse-tray";
/// The tooltip Rusty Muse carries when it has nothing to say.
pub const DEFAULT_TOOLTIP: &str = "Rusty Muse";

#[cfg(windows)]
const START_WITH_LABEL: &str = "Start with Windows";
#[cfg(target_os = "linux")]
const START_WITH_LABEL: &str = "Start with desktop";
#[cfg(windows)]
const START_WITH_REFUSED: &str = "Rusty Muse start with Windows";
#[cfg(target_os = "linux")]
const START_WITH_REFUSED: &str = "Rusty Muse start with desktop";
#[cfg(windows)]
const START_WITH_REFUSED_DETAIL: &str = "Windows refused the change";
#[cfg(target_os = "linux")]
const START_WITH_REFUSED_DETAIL: &str = "The desktop session refused the change";

pub struct TrayHandles {
    pub destroy_enabled: Mutex<CheckMenuItem<Wry>>,
    /// Greyed out while destroy is disabled.
    pub destroy_now: Mutex<MenuItem<Wry>>,
    pub start_with_windows: Mutex<CheckMenuItem<Wry>>,
    pub update_checks: Mutex<CheckMenuItem<Wry>>,
    pub download_dialog: Mutex<CheckMenuItem<Wry>>,
    /// Enabled only while a quick tunnel is Ready so one click opens the URL handoff.
    pub tunnel_link: Mutex<MenuItem<Wry>>,
    /// One entry per zoom step, in menu order: the factor and its check item.
    pub zoom: Mutex<Vec<(f64, CheckMenuItem<Wry>)>>,
}

pub fn build(app: &AppHandle) -> tauri::Result<()> {
    let config = app.state::<AppCore>().config_snapshot();

    let open = MenuItem::with_id(app, "open", "Open Rusty Muse", true, None::<&str>)?;
    let screenshot = MenuItem::with_id(
        app,
        "screenshot",
        "Screenshot to clipboard",
        true,
        None::<&str>,
    )?;
    let destroy_enabled = CheckMenuItem::with_id(
        app,
        "destroy-enabled",
        "Enable destroy",
        true,
        config.destroy_enabled,
        None::<&str>,
    )?;
    let start_with_windows = CheckMenuItem::with_id(
        app,
        "start-with-windows",
        START_WITH_LABEL,
        true,
        config.start_with_windows,
        None::<&str>,
    )?;
    let check_updates = MenuItem::with_id(
        app,
        "check-updates",
        "Check for updates",
        true,
        None::<&str>,
    )?;
    let download_dialog = CheckMenuItem::with_id(
        app,
        "download-dialog",
        "Download complete dialog",
        true,
        config.download_complete_dialog,
        None::<&str>,
    )?;
    let update_checks = CheckMenuItem::with_id(
        app,
        "check-updates-auto",
        "Check for updates automatically",
        true,
        config.update_check_enabled,
        None::<&str>,
    )?;
    let send_log = MenuItem::with_id(app, "send-log", "Save log for support", true, None::<&str>)?;
    let downloads = MenuItem::with_id(
        app,
        "downloads-folder",
        "Open Downloads folder",
        true,
        None::<&str>,
    )?;
    let destroy_now = MenuItem::with_id(
        app,
        "destroy-now",
        "Destroy now",
        config.destroy_enabled,
        None::<&str>,
    )?;
    let tunnel_link = MenuItem::with_id(
        app,
        "tunnel-link",
        "Open connection link",
        false,
        None::<&str>,
    )?;
    #[cfg(target_os = "linux")]
    let safe_mode_relaunch = MenuItem::with_id(
        app,
        "linux-safe-mode-relaunch",
        "Restart in safe mode",
        true,
        None::<&str>,
    )?;
    let options = MenuItem::with_id(app, "rusty-options", "Rusty Options", true, None::<&str>)?;
    let kill_switch = MenuItem::with_id(
        app,
        "kill-switch",
        "Kill Switch (Confirm; 2x Emergency Stop)",
        true,
        None::<&str>,
    )?;
    let quit = MenuItem::with_id(app, "quit", "Quit Rusty Muse", true, None::<&str>)?;
    let first_separator = PredefinedMenuItem::separator(app)?;
    let second_separator = PredefinedMenuItem::separator(app)?;

    let mut zoom_items: Vec<(f64, CheckMenuItem<Wry>)> = Vec::new();
    let mut zoom_menu = SubmenuBuilder::new(app, "Zoom");
    for factor in zoom::STEPS {
        let item = CheckMenuItem::with_id(
            app,
            format!("zoom-{}", zoom::percent(factor)),
            format!("{}%", zoom::percent(factor)),
            true,
            zoom::is_current(config.zoom_factor, factor),
            None::<&str>,
        )?;
        zoom_menu = zoom_menu.item(&item);
        zoom_items.push((factor, item));
    }
    let zoom_menu = zoom_menu.build()?;

    let menu = MenuBuilder::new(app)
        .items(&[
            &open,
            &screenshot,
            &first_separator,
            &destroy_enabled,
            &start_with_windows,
            &download_dialog,
            &zoom_menu,
            &check_updates,
            &update_checks,
            &send_log,
            &downloads,
            &destroy_now,
            &second_separator,
            &tunnel_link,
            #[cfg(target_os = "linux")]
            &safe_mode_relaunch,
            &options,
            &kill_switch,
            &quit,
        ])
        .build()?;

    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip(DEFAULT_TOOLTIP)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| {
            on_menu(app, event.id().as_ref());
        })
        .on_tray_icon_event(|tray, event| match event {
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } => {
                windowing::toggle_from_tray(tray.app_handle());
            }
            TrayIconEvent::Enter { .. } => {
                crate::icon_anim::on_tray_hover(tray.app_handle());
            }
            _ => {}
        });

    let initial_icon = crate::icon_anim::initial_tray_icon(
        config.icon_animation_enabled,
        crate::platform::prefers_reduced_motion(),
    );
    builder = builder.icon(initial_icon);
    builder.build(app)?;

    app.manage(TrayHandles {
        destroy_enabled: Mutex::new(destroy_enabled),
        destroy_now: Mutex::new(destroy_now),
        start_with_windows: Mutex::new(start_with_windows),
        update_checks: Mutex::new(update_checks),
        download_dialog: Mutex::new(download_dialog),
        tunnel_link: Mutex::new(tunnel_link),
        zoom: Mutex::new(zoom_items),
    });
    Ok(())
}

/// Swaps the tray icon when the desktop has a usable tray. Never panics or
/// touches AppIndicator on a stock GNOME session without a tray watcher.
pub fn set_icon(app: &AppHandle, icon: tauri::image::Image<'static>) {
    if !crate::platform::tray_available() {
        return;
    }
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        if let Err(error) = tray.set_icon(Some(icon)) {
            log::debug!("could not swap the tray icon: {error}");
        }
    }
}

/// Moves the checkmark to the factor in use, so the menu never shows two ticks
/// or none. Called from every zoom change, the tray itself included.
pub fn sync_zoom_checks(app: &AppHandle, factor: f64) {
    let Some(handles) = app.try_state::<TrayHandles>() else {
        return;
    };
    let Ok(items) = handles.zoom.lock() else {
        return;
    };
    for (step, item) in items.iter() {
        if let Err(error) = item.set_checked(zoom::is_current(factor, *step)) {
            log::warn!("could not move a zoom checkmark: {error}");
        }
    }
}

/// Sets the tray tooltip. A missing tray or a refused call is logged, never
/// fatal: the tooltip is a courtesy, not part of the download itself. AppIndicator
/// carries no tooltip on Linux, so the notice lives in the Windows path only.
#[cfg(windows)]
pub fn set_tooltip(app: &AppHandle, text: &str) {
    match app.tray_by_id(TRAY_ID) {
        Some(tray) => {
            if let Err(error) = tray.set_tooltip(Some(text)) {
                log::warn!("could not set the tray tooltip: {error}");
            }
        }
        None => log::warn!("no tray icon to carry the tooltip: {text}"),
    }
}

/// Puts the plain tooltip back once a download notice has had its run.
#[cfg(windows)]
pub fn restore_tooltip_after(app: &AppHandle, delay: Duration) {
    let app = app.clone();
    thread::spawn(move || {
        thread::sleep(delay);
        set_tooltip(&app, DEFAULT_TOOLTIP);
    });
}

fn on_menu(app: &AppHandle, id: &str) {
    match id {
        "open" => windowing::summon(app),
        "screenshot" => windowing::screenshot_to_clipboard(app),
        "check-updates" => updater::check_from_menu(app),
        "check-updates-auto" => {
            let core = app.state::<AppCore>();
            let wanted = !core.config_snapshot().update_check_enabled;
            windowing::change_config(app, |config| config.update_check_enabled = wanted);
            log::info!("automatic update checks set to {wanted}");
            if let Some(handles) = app.try_state::<TrayHandles>() {
                if let Ok(item) = handles.update_checks.lock() {
                    let _ = item.set_checked(wanted);
                }
            }
            crate::options::notify_changed(app);
        }
        "send-log" => report::save_support_log(app),
        // The gate lives in `windowing::destroy_now` (AppCore::destroy_now_refusal).
        "destroy-now" => windowing::destroy_now(app),
        "destroy-enabled" => {
            let core = app.state::<AppCore>();
            let wanted = !core.config_snapshot().destroy_enabled;
            windowing::change_config(app, |config| config.destroy_enabled = wanted);
            log::info!("destroy enabled set to {wanted}");
            // The checkmark and Destroy now move together: greyed out and
            // unclickable while the window is protected.
            sync_destroy_items(app, wanted);
            if wanted && core.phase_now() == crate::state::Phase::HiddenSuspended {
                log::info!("destroy enabled; the threshold applies from its next tick");
            }
            crate::options::notify_changed(app);
        }
        "start-with-windows" => {
            let core = app.state::<AppCore>();
            let wanted = !core.config_snapshot().start_with_windows;
            let result = if wanted {
                app.autolaunch().enable()
            } else {
                app.autolaunch().disable()
            };
            match result {
                Ok(()) => {
                    windowing::change_config(app, |config| config.start_with_windows = wanted);
                    log::info!("start with windows set to {wanted}");
                    if let Some(handles) = app.try_state::<TrayHandles>() {
                        if let Ok(item) = handles.start_with_windows.lock() {
                            let _ = item.set_checked(wanted);
                        }
                    }
                    crate::options::notify_changed(app);
                }
                Err(error) => {
                    log::warn!("could not change start with windows: {error}");
                    // muda may have already flipped the checkmark to match the
                    // click. Put it back on the state Windows actually has, so
                    // the menu does not promise an autostart that does not
                    // exist (B13).
                    let actual = app.autolaunch().is_enabled().unwrap_or(wanted);
                    if let Some(handles) = app.try_state::<TrayHandles>() {
                        if let Ok(item) = handles.start_with_windows.lock() {
                            let _ = item.set_checked(actual);
                        }
                    }
                    crate::notify::toast(
                        app,
                        START_WITH_REFUSED,
                        &format!("{START_WITH_REFUSED_DETAIL}: {error}"),
                    );
                }
            }
        }
        "download-dialog" => {
            let core = app.state::<AppCore>();
            let wanted = !core.config_snapshot().download_complete_dialog;
            windowing::change_config(app, |config| config.download_complete_dialog = wanted);
            log::info!("download complete dialog set to {wanted}");
            if let Some(handles) = app.try_state::<TrayHandles>() {
                if let Ok(item) = handles.download_dialog.lock() {
                    let _ = item.set_checked(wanted);
                }
            }
            crate::options::notify_changed(app);
        }
        "downloads-folder" => {
            let dir = app.state::<AppCore>().downloads_dir.clone();
            let target = dir.to_string_lossy().to_string();
            if let Err(error) =
                tauri_plugin_opener::OpenerExt::opener(app).open_path(target, None::<&str>)
            {
                log::warn!("could not open downloads folder: {error}");
            }
        }
        id if id.starts_with("zoom-") => {
            let percent = id
                .strip_prefix("zoom-")
                .and_then(|value| value.parse::<i64>().ok());
            match percent {
                Some(percent) => {
                    zoom::set(app, zoom::from_percent(percent), "tray menu");
                }
                None => log::warn!("unknown zoom menu id {id}"),
            }
        }
        "tunnel-link" => crate::reconnect_ui::open_for_ready(app),
        #[cfg(target_os = "linux")]
        "linux-safe-mode-relaunch" => crate::platform::relaunch_in_safe_mode(app),
        "rusty-options" => crate::options::open(app),
        "kill-switch" => crate::options::request_kill_switch(app, "tray"),
        "quit" => windowing::quit(app),
        _ => {}
    }
}

/// Puts the Start with Windows checkmark on the state the registry actually
/// has. Called after any autostart change, successful or not, so the menu can
/// not end up promising an entry Windows refused to write.
pub fn sync_start_with_windows(app: &AppHandle, enabled: bool) {
    if let Some(handles) = app.try_state::<TrayHandles>() {
        if let Ok(item) = handles.start_with_windows.lock() {
            let _ = item.set_checked(enabled);
        }
    }
}

/// Synchronizes every tray checkmark and enabled item from the saved config.
pub fn sync_all(app: &AppHandle, config: &crate::config::Config) {
    sync_destroy_items(app, config.destroy_enabled);
    sync_start_with_windows(app, config.start_with_windows);
    sync_zoom_checks(app, config.zoom_factor);
    if let Some(handles) = app.try_state::<TrayHandles>() {
        if let Ok(item) = handles.update_checks.lock() {
            let _ = item.set_checked(config.update_check_enabled);
        }
        if let Ok(item) = handles.download_dialog.lock() {
            let _ = item.set_checked(config.download_complete_dialog);
        }
    }
}

/// Enables the quick-tunnel handoff tray item only while a quick tunnel is
/// Ready (disabled in named-endpoint mode or while stopped).
pub fn sync_tunnel_link_item(app: &AppHandle, enabled: bool) {
    if let Some(handles) = app.try_state::<TrayHandles>() {
        if let Ok(item) = handles.tunnel_link.lock() {
            let _ = item.set_enabled(enabled);
        }
    }
}

/// Moves the Enable destroy checkmark and the Destroy now greyed out state
/// together. Called after the toggle and after any other config change that
/// touches `destroy_enabled`.
pub fn sync_destroy_items(app: &AppHandle, enabled: bool) {
    if let Some(handles) = app.try_state::<TrayHandles>() {
        if let Ok(item) = handles.destroy_enabled.lock() {
            let _ = item.set_checked(enabled);
        }
        if let Ok(item) = handles.destroy_now.lock() {
            let _ = item.set_enabled(enabled);
        }
    }
}
