//! Redesigned, isolated Update Available & Release Notes popup window.
//!
//! Runs as a separate local window (`label = "update"`) with its own minimal
//! capability file (`capabilities/update.json`). Every command checks
//! `window.label() == "update"`, `on_navigation` allows ONLY the exact
//! `update.html` URL, and the remote `muse.ai` main window keeps zero API
//! access. Closing the window resolves the prompt to `Choice::Later`.

use std::sync::mpsc::{self, Sender};
use std::sync::Mutex;

use serde::Serialize;
use tauri::{
    AppHandle, Manager, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent,
};

use crate::dialogs::Choice;

pub const UPDATE_WINDOW_LABEL: &str = "update";

#[cfg(windows)]
const UPDATE_PAGE: &str = "http://tauri.localhost/update.html";
#[cfg(target_os = "linux")]
const UPDATE_PAGE: &str = "tauri://localhost/update.html";

#[derive(Debug, Clone, Serialize)]
pub struct UpdateOffer {
    pub version: String,
    pub current_version: String,
    pub channel: String,
    pub notes: String,
    pub manual_only: bool,
    pub release_url: String,
}

struct PendingOffer {
    offer: UpdateOffer,
    tx: Option<Sender<Choice>>,
}

static PENDING: Mutex<Option<PendingOffer>> = Mutex::new(None);

pub fn is_update_url(url: &Url) -> bool {
    url.as_str() == UPDATE_PAGE
}

pub fn ensure_update_window(label: &str) -> Result<(), String> {
    if label == UPDATE_WINDOW_LABEL {
        Ok(())
    } else {
        log::warn!("blocked update popup command from unexpected window label={label}");
        Err("forbidden".to_string())
    }
}

pub fn map_response(choice: &str) -> Choice {
    match choice.trim().to_ascii_lowercase().as_str() {
        "install" => Choice::Install,
        "notes" => Choice::Notes,
        _ => Choice::Later,
    }
}

fn finish_pending(choice: Choice) {
    let tx = PENDING
        .lock()
        .ok()
        .and_then(|mut slot| slot.as_mut().and_then(|p| p.tx.take()));
    if let Some(sender) = tx {
        let _ = sender.send(choice);
    }
}

/// Shows the redesigned Update Available popup and waits for the user's choice.
/// Returns `None` if the window cannot be created so the caller falls back to
/// the native OS dialog.
pub fn ask_update(app: &AppHandle, offer: UpdateOffer) -> Option<Choice> {
    if let Some(existing) = app.get_webview_window(UPDATE_WINDOW_LABEL) {
        let _ = existing.destroy();
    }
    let (tx, rx) = mpsc::channel();
    let title = format!("Rusty Muse {} available", offer.version);
    if let Ok(mut slot) = PENDING.lock() {
        *slot = Some(PendingOffer {
            offer,
            tx: Some(tx),
        });
    } else {
        return None;
    }

    let built = crate::own_ui::with_pre_acquired_window_guard(|| {
        WebviewWindowBuilder::new(
            app,
            UPDATE_WINDOW_LABEL,
            WebviewUrl::App("update.html".into()),
        )
        .title(&title)
        .visible(false)
        .inner_size(560.0, 540.0)
        .min_inner_size(460.0, 420.0)
        .center()
        .on_navigation(|url| {
            if is_update_url(url) {
                true
            } else {
                log::warn!(
                    "blocked navigation from update popup to {}",
                    crate::navigation::origin_label(url)
                );
                false
            }
        })
        .build()
    });

    let (window, guard) = match built {
        Ok(pair) => pair,
        Err(error) => {
            log::warn!("could not open redesigned update popup ({error}), using native dialog");
            if let Ok(mut slot) = PENDING.lock() {
                *slot = None;
            }
            return None;
        }
    };

    crate::own_ui::attach_guard_until_destroyed(&window, guard);
    crate::icon_anim::set_static_window_icon(&window);
    window.on_window_event(|event| {
        if matches!(event, WindowEvent::Destroyed) {
            finish_pending(Choice::Later);
        }
    });
    let _ = window.show();
    let _ = window.set_focus();

    let choice = rx.recv().unwrap_or(Choice::Later);
    if let Ok(mut slot) = PENDING.lock() {
        *slot = None;
    }
    Some(choice)
}

#[tauri::command]
pub fn update_get_offer(window: WebviewWindow) -> Result<UpdateOffer, String> {
    ensure_update_window(window.label())?;
    PENDING
        .lock()
        .ok()
        .and_then(|slot| slot.as_ref().map(|p| p.offer.clone()))
        .ok_or_else(|| "no pending update offer".to_string())
}

#[tauri::command]
pub fn update_respond(window: WebviewWindow, app: AppHandle, choice: String) -> Result<(), String> {
    ensure_update_window(window.label())?;
    let mapped = map_response(&choice);
    finish_pending(mapped);
    if let Some(win) = app.get_webview_window(UPDATE_WINDOW_LABEL) {
        let _ = win.destroy();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_commands_accept_only_update_window_label() {
        assert!(ensure_update_window(UPDATE_WINDOW_LABEL).is_ok());
        assert!(ensure_update_window("main").is_err());
        assert!(ensure_update_window("options").is_err());
    }

    #[test]
    fn update_navigation_allows_only_exact_update_page() {
        assert!(is_update_url(&Url::parse(UPDATE_PAGE).unwrap()));
        assert!(!is_update_url(&Url::parse("https://muse.ai").unwrap()));
        assert!(!is_update_url(
            &Url::parse(&format!("{UPDATE_PAGE}?x=1")).unwrap()
        ));
    }

    #[test]
    fn map_response_handles_all_actions_and_defaults_to_later() {
        assert_eq!(map_response("install"), Choice::Install);
        assert_eq!(map_response("notes"), Choice::Notes);
        assert_eq!(map_response("later"), Choice::Later);
        assert_eq!(map_response("unknown"), Choice::Later);
    }
}
