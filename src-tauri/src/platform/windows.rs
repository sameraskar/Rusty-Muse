//! Windows implementations. Every function here is the code the Windows build
//! already used, moved behind one interface so the shared modules stay
//! platform neutral.

use std::path::Path;

use tauri::{AppHandle, WebviewWindow};

/// Windows is logging off, restarting or shutting down. Hiding to the tray then
/// would make the shutdown wait on us, so the exit is allowed through (B21).
pub fn system_is_shutting_down() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SHUTTINGDOWN};
    unsafe { GetSystemMetrics(SM_SHUTTINGDOWN) != 0 }
}

/// On Windows a tray build failure stops setup instead of continuing, so the
/// tray is always there once the window exists.
pub fn tray_available() -> bool {
    true
}

pub fn suspend(window: &WebviewWindow) {
    crate::webview_windows::suspend(window);
}

pub fn resume(window: &WebviewWindow) {
    crate::webview_windows::resume(window);
}

pub fn install_webview_hooks(window: &WebviewWindow, app: &AppHandle, downloads_dir: &Path) {
    crate::webview_hooks::install(window, app, downloads_dir);
}

pub fn install_zoom_keys(window: &WebviewWindow, app: &AppHandle) {
    crate::zoom::install_keys(window, app);
}

pub fn capture_screenshot_to_clipboard() -> Result<(), String> {
    crate::screenshot::capture_primary_to_clipboard()
}
