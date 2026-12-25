//! Windows implementations. Every function here is the code the Windows build
//! already used, moved behind one interface so the shared modules stay
//! platform neutral.

use std::path::{Path, PathBuf};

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

/// Native Windows folder picker executed on a dedicated STA thread so COM
/// apartment initialization never collides with WebView2.
pub fn pick_folder() -> Option<PathBuf> {
    let _modal = crate::own_ui::dialog_guard();
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("muse-folder-picker".to_string())
        .spawn(move || {
            let picked = pick_folder_sta();
            let _ = tx.send(picked);
        });
    rx.recv().ok().flatten()
}

fn pick_folder_sta() -> Option<PathBuf> {
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS,
        SIGDN_FILESYSPATH,
    };

    unsafe {
        let init_hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let should_uninit = init_hr.is_ok();
        let result = (|| -> Option<PathBuf> {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?;
            let mut opts = dialog.GetOptions().ok()?;
            opts |= FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST;
            dialog.SetOptions(opts).ok()?;
            dialog
                .SetTitle(windows::core::w!("Select folder for Rusty Muse"))
                .ok()?;
            if dialog.Show(None).is_err() {
                return None;
            }
            let item = dialog.GetResult().ok()?;
            let display = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
            if display.is_null() {
                return None;
            }
            let path = display.to_string().ok().map(PathBuf::from);
            CoTaskMemFree(Some(display.0 as *const core::ffi::c_void));
            path
        })();
        if should_uninit {
            CoUninitialize();
        }
        result
    }
}
