//! Toasts for the shell's own messages.
//!
//! Windows: not through the notification plugin. Its backend runs the real
//! WinRT call on a background task and throws the result away, so every
//! failure looked like a success. That is how 1.1.0 logged "notification
//! shown" on SAM_11 for a toast that never appeared. notify-rust is the same
//! call the plugin made, minus the discarded result, so the log now carries
//! the real outcome: accepted by Windows, or failed with the error and its
//! HRESULT.
//!
//! Linux: notify-rust talks to the desktop notification service over
//! org.freedesktop.Notifications. There is no AppUserModelID and no Windows
//! toast code on this path.

#[cfg(windows)]
mod windows_impl {
    use tauri::AppHandle;

    /// One Windows toast, off the caller's thread. Windows accepting the toast
    /// is not proof it is on screen, so the line says accepted, never shown.
    pub fn toast(app: &AppHandle, title: &str, body: &str) {
        let app_id = app.config().identifier.clone();
        let title = title.to_string();
        let body = body.to_string();
        std::thread::spawn(move || {
            let mut notification = notify_rust::Notification::new();
            notification.app_id(&app_id);
            notification.summary(&title);
            notification.body(&body);
            match notification.show() {
                Ok(_) => log::info!(
                    "notification attempt: accepted by Windows, app id {app_id}, title {title}"
                ),
                Err(error) => log::warn!(
                    "notification attempt failed: app id {app_id}, title {title}: {error}"
                ),
            }
        });
    }

    /// Shows a Windows toast. Windows `notify-rust` does not expose an
    /// activation callback, so the tray menu carries the one-click action.
    pub fn toast_with_action(
        app: &AppHandle,
        title: &str,
        body: &str,
        _action_label: &str,
        _on_click: impl FnOnce(AppHandle) + Send + 'static,
    ) {
        toast(app, title, body);
    }
}

#[cfg(target_os = "linux")]
mod linux_impl {
    use tauri::AppHandle;

    /// One desktop notification, off the caller's thread. Whether it is on
    /// screen depends on the desktop environment's notification daemon, so the
    /// log says submitted, never shown. There is no AppUserModelID here: the
    /// daemon matches the notification to the app by name and desktop entry.
    pub fn toast(_app: &AppHandle, title: &str, body: &str) {
        let title = title.to_string();
        let body = body.to_string();
        std::thread::spawn(move || {
            let mut notification = notify_rust::Notification::new();
            notification.summary(&title);
            notification.body(&body);
            notification.urgency(notify_rust::Urgency::Normal);
            match notification.show() {
                Ok(_) => log::info!(
                    "notification attempt: submitted to the notification service, title {title}"
                ),
                Err(error) => log::warn!("notification attempt failed: title {title}: {error}"),
            }
        });
    }

    /// Submits a desktop notification with a default click action that invokes
    /// `on_click` when the user clicks the notification.
    pub fn toast_with_action(
        app: &AppHandle,
        title: &str,
        body: &str,
        action_label: &str,
        on_click: impl FnOnce(AppHandle) + Send + 'static,
    ) {
        let app = app.clone();
        let title = title.to_string();
        let body = body.to_string();
        let action_label = action_label.to_string();
        std::thread::spawn(move || {
            let mut notification = notify_rust::Notification::new();
            notification.summary(&title);
            notification.body(&body);
            notification.urgency(notify_rust::Urgency::Normal);
            notification.action("default", &action_label);
            match notification.show() {
                Ok(handle) => {
                    log::info!(
                        "notification attempt: submitted to the notification service, title {title}"
                    );
                    handle.wait_for_action(move |action| {
                        if action == "default" {
                            on_click(app);
                        }
                    });
                }
                Err(error) => log::warn!("notification attempt failed: title {title}: {error}"),
            }
        });
    }
}

#[cfg(target_os = "linux")]
pub use linux_impl::{toast, toast_with_action};
#[cfg(windows)]
pub use windows_impl::{toast, toast_with_action};
