//! Windows implementations. Every function here is the code the Windows build
//! already used, moved behind one interface so the shared modules stay
//! platform neutral.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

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

/// True when Windows client-area animations ("Animation effects") are turned off.
pub fn prefers_reduced_motion() -> bool {
    use core::ffi::c_void;
    use windows::core::BOOL;
    use windows::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };
    let mut enabled = BOOL(1);
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(&mut enabled as *mut BOOL as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
    };
    ok && !enabled.as_bool()
}

/// Selects the closest pre-rendered tray and window/taskbar icon sizes for the
/// current Windows DPI metrics.
pub fn select_icon_sizes(small_px: i32, large_px: i32) -> (u16, u16) {
    let tray = if small_px >= 24 { 32 } else { 16 };
    let window = if large_px >= 40 { 48 } else { 32 };
    (tray, window)
}

/// Returns `(tray_size, window_size)` matching the pre-rendered icon frames.
pub fn preferred_icon_sizes() -> (u16, u16) {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXICON, SM_CXSMICON};
    let small_px = unsafe { GetSystemMetrics(SM_CXSMICON) };
    let large_px = unsafe { GetSystemMetrics(SM_CXICON) };
    select_icon_sizes(small_px, large_px)
}

/// Converts top-down RGBA pixels into a Win32 32-bit BGRA `HICON` with a
/// proper 1-bit-per-pixel AND mask so Windows renders full 8-bit alpha
/// transparency cleanly on both dark and light taskbars.
fn rgba_to_hicon(
    rgba: &[u8],
    width: u32,
    height: u32,
) -> Result<windows::Win32::UI::WindowsAndMessaging::HICON, String> {
    use windows::Win32::UI::WindowsAndMessaging::CreateIcon;

    let pixel_count = (width as usize).saturating_mul(height as usize);
    if rgba.len() != pixel_count.saturating_mul(4) || width == 0 || height == 0 {
        return Err(format!("invalid RGBA icon size {width}x{height}"));
    }

    let mut bgra = Vec::with_capacity(rgba.len());
    for chunk in rgba.chunks_exact(4) {
        bgra.push(chunk[2]);
        bgra.push(chunk[1]);
        bgra.push(chunk[0]);
        bgra.push(chunk[3]);
    }

    // 1-bit-per-pixel AND mask padded to 16-bit (WORD) scanline boundaries.
    let mask_stride = (width as usize).div_ceil(16) * 2;
    let mut and_mask = vec![0u8; mask_stride * height as usize];
    for y in 0..height as usize {
        for x in 0..width as usize {
            let alpha = rgba[(y * width as usize + x) * 4 + 3];
            if alpha == 0 {
                and_mask[y * mask_stride + (x / 8)] |= 1u8 << (7 - (x % 8));
            }
        }
    }

    unsafe {
        CreateIcon(
            None,
            width as i32,
            height as i32,
            1,
            32,
            and_mask.as_ptr(),
            bgra.as_ptr(),
        )
    }
    .map_err(|error| format!("CreateIcon failed for {width}x{height}: {error}"))
}

struct WinHiconBank {
    small: Vec<isize>,
    big: Vec<isize>,
}

static WIN_HICONS: OnceLock<WinHiconBank> = OnceLock::new();

fn win_hicon_bank() -> &'static WinHiconBank {
    WIN_HICONS.get_or_init(|| {
        let bank = crate::icon_anim::frame_bank();
        let (small_size, big_size) = preferred_icon_sizes();
        let mut small = Vec::with_capacity(crate::icon_anim::FRAME_COUNT);
        let mut big = Vec::with_capacity(crate::icon_anim::FRAME_COUNT);
        for frame in 0..crate::icon_anim::FRAME_COUNT {
            let (sw, srgba) = bank.rgba_frame(small_size, frame);
            let sh = rgba_to_hicon(srgba, sw, sw)
                .map(|h| h.0 as isize)
                .unwrap_or(0);
            small.push(sh);
            let (bw, brgba) = bank.rgba_frame(big_size, frame);
            let bh = rgba_to_hicon(brgba, bw, bw)
                .map(|h| h.0 as isize)
                .unwrap_or(0);
            big.push(bh);
        }
        WinHiconBank { small, big }
    })
}

/// Sends `WM_SETICON` for BOTH `ICON_BIG` (taskbar + Alt+Tab) and `ICON_SMALL`
/// (caption/titlebar). Tauri's `window.set_icon()` routes through `tao`'s
/// `set_window_icon()`, which sends `ICON_SMALL` only and leaves `ICON_BIG`
/// unset (`0x0`), causing the Windows taskbar to ignore morph frames and fall
/// back to cached shell icons.
fn apply_hicons_to_hwnd(
    hwnd: windows::Win32::Foundation::HWND,
    small: windows::Win32::UI::WindowsAndMessaging::HICON,
    big: windows::Win32::UI::WindowsAndMessaging::HICON,
) {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{SendMessageW, ICON_BIG, ICON_SMALL, WM_SETICON};

    unsafe {
        if !big.is_invalid() {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(ICON_BIG as usize)),
                Some(LPARAM(big.0 as isize)),
            );
        }
        if !small.is_invalid() {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(ICON_SMALL as usize)),
                Some(LPARAM(small.0 as isize)),
            );
        }
    }
}

/// Applies the pre-rendered morph frame to both the Windows taskbar (`ICON_BIG`)
/// and window titlebar (`ICON_SMALL`).
pub fn set_window_icon_frame(window: &WebviewWindow, frame: usize) {
    use core::ffi::c_void;
    use windows::Win32::UI::WindowsAndMessaging::HICON;

    let hwnd = match window.hwnd() {
        Ok(hwnd) => hwnd,
        Err(error) => {
            log::debug!("could not read window HWND for icon swap: {error}");
            return;
        }
    };
    let bank = win_hicon_bank();
    let idx = frame.min(crate::icon_anim::DESIGN_2_FRAME);
    let small = HICON(bank.small[idx] as *mut c_void);
    let big = HICON(bank.big[idx] as *mut c_void);
    apply_hicons_to_hwnd(hwnd, small, big);
}

pub fn suspend(window: &WebviewWindow) {
    crate::webview_windows::suspend(window);
}

pub fn resume(window: &WebviewWindow) {
    crate::webview_windows::resume(window);
}

/// Brings the window to the foreground, with a brief `AttachThreadInput`
/// fallback when Windows denies `SetForegroundWindow` (for example after an
/// IPC single-instance summon while another app holds focus lock).
pub fn raise_window_foreground(window: &WebviewWindow) {
    if let Err(error) = window.unminimize() {
        log::warn!("could not unminimize the window: {error}");
    }
    if let Err(error) = window.show() {
        log::warn!("could not show the window: {error}");
    }
    if let Ok(hwnd) = window.hwnd() {
        use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
        use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
        use windows::Win32::UI::WindowsAndMessaging::{
            BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, IsIconic,
            SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW,
        };
        unsafe {
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            } else {
                let _ = ShowWindow(hwnd, SW_SHOW);
            }
            if !SetForegroundWindow(hwnd).as_bool() {
                let fg = GetForegroundWindow();
                let fg_tid = if !fg.0.is_null() {
                    GetWindowThreadProcessId(fg, None)
                } else {
                    0
                };
                let cur_tid = GetCurrentThreadId();
                if fg_tid != 0 && fg_tid != cur_tid {
                    let attached = AttachThreadInput(cur_tid, fg_tid, true).as_bool();
                    let _ = BringWindowToTop(hwnd);
                    let _ = SetForegroundWindow(hwnd);
                    let _ = SetFocus(Some(hwnd));
                    if attached {
                        let _ = AttachThreadInput(cur_tid, fg_tid, false);
                    }
                } else {
                    let _ = BringWindowToTop(hwnd);
                    let _ = SetForegroundWindow(hwnd);
                }
            }
        }
    }
    if let Err(error) = window.set_focus() {
        log::warn!("could not focus the window: {error}");
    }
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

/// Copies UTF-8 text to the Windows clipboard as `CF_UNICODETEXT`.
pub fn copy_text_to_clipboard(text: &str) -> Result<(), String> {
    use windows::Win32::Foundation::{HANDLE, HGLOBAL};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    use windows::Win32::System::Ole::CF_UNICODETEXT;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalFree(hmem: HGLOBAL) -> HGLOBAL;
    }

    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = wide.len().saturating_mul(std::mem::size_of::<u16>());

    unsafe {
        let global = GlobalAlloc(GMEM_MOVEABLE, byte_len)
            .map_err(|error| format!("could not allocate clipboard memory: {error}"))?;
        let target = GlobalLock(global);
        if target.is_null() {
            let _ = GlobalFree(global);
            return Err("could not lock the clipboard memory".to_string());
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr().cast::<u8>(), target.cast::<u8>(), byte_len);
        let _ = GlobalUnlock(global);

        let mut opened = false;
        let mut last_error = None;
        for attempt in 0..5 {
            match OpenClipboard(None) {
                Ok(()) => {
                    opened = true;
                    break;
                }
                Err(error) => {
                    last_error = Some(error);
                    if attempt < 4 {
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                }
            }
        }
        if !opened {
            let _ = GlobalFree(global);
            let detail = last_error
                .map(|e| e.to_string())
                .unwrap_or_else(|| "the clipboard stayed locked".to_string());
            return Err(format!("could not open the clipboard: {detail}"));
        }

        let handle = Some(HANDLE(global.0));
        let placed = EmptyClipboard()
            .map_err(|error| format!("could not clear the clipboard: {error}"))
            .and_then(|()| {
                SetClipboardData(CF_UNICODETEXT.0 as u32, handle)
                    .map(|_| ())
                    .map_err(|error| format!("clipboard write failed: {error}"))
            });
        if placed.is_err() {
            let _ = GlobalFree(global);
        }
        let _ = CloseClipboard();
        placed
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_icon_sizes_matches_standard_and_hidpi_windows_metrics() {
        assert_eq!(select_icon_sizes(16, 32), (16, 32));
        assert_eq!(select_icon_sizes(20, 40), (16, 48));
        assert_eq!(select_icon_sizes(24, 48), (32, 48));
        assert_eq!(select_icon_sizes(32, 64), (32, 48));
    }

    #[test]
    fn wm_seticon_updates_both_big_and_small_icons_across_morph_frames() {
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyIcon, DestroyWindow, ICON_BIG, ICON_SMALL, WINDOW_EX_STYLE,
            WINDOW_STYLE,
        };

        let bank = crate::icon_anim::frame_bank();
        let (s0_sz, s0_px) = bank.rgba_frame(16, crate::icon_anim::DESIGN_1_FRAME);
        let (b0_sz, b0_px) = bank.rgba_frame(32, crate::icon_anim::DESIGN_1_FRAME);
        let (s16_sz, s16_px) = bank.rgba_frame(16, crate::icon_anim::DESIGN_2_FRAME);
        let (b16_sz, b16_px) = bank.rgba_frame(32, crate::icon_anim::DESIGN_2_FRAME);

        let small_0 = rgba_to_hicon(s0_px, s0_sz, s0_sz).expect("small frame 0");
        let big_0 = rgba_to_hicon(b0_px, b0_sz, b0_sz).expect("big frame 0");
        let small_16 = rgba_to_hicon(s16_px, s16_sz, s16_sz).expect("small frame 16");
        let big_16 = rgba_to_hicon(b16_px, b16_sz, b16_sz).expect("big frame 16");
        assert!(!small_0.is_invalid() && !big_0.is_invalid());
        assert!(!small_16.is_invalid() && !big_16.is_invalid());

        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                windows::core::w!("STATIC"),
                windows::core::w!("Rusty Muse Icon Test"),
                WINDOW_STYLE(0),
                0,
                0,
                1,
                1,
                None,
                None,
                None,
                None,
            )
        }
        .expect("create hidden test HWND");

        fn get_icon(hwnd: windows::Win32::Foundation::HWND, kind: u32) -> isize {
            use windows::Win32::Foundation::{LPARAM, WPARAM};
            use windows::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_GETICON};
            unsafe {
                SendMessageW(
                    hwnd,
                    WM_GETICON,
                    Some(WPARAM(kind as usize)),
                    Some(LPARAM(0)),
                )
                .0
            }
        }

        apply_hicons_to_hwnd(hwnd, small_0, big_0);
        let got_big_0 = get_icon(hwnd, ICON_BIG);
        let got_small_0 = get_icon(hwnd, ICON_SMALL);
        assert_eq!(got_big_0, big_0.0 as isize);
        assert_eq!(got_small_0, small_0.0 as isize);
        assert_ne!(got_big_0, 0);

        apply_hicons_to_hwnd(hwnd, small_16, big_16);
        let got_big_16 = get_icon(hwnd, ICON_BIG);
        let got_small_16 = get_icon(hwnd, ICON_SMALL);
        assert_eq!(got_big_16, big_16.0 as isize);
        assert_eq!(got_small_16, small_16.0 as isize);
        assert_ne!(got_big_16, got_big_0);

        unsafe {
            let _ = DestroyWindow(hwnd);
            let _ = DestroyIcon(small_0);
            let _ = DestroyIcon(big_0);
            let _ = DestroyIcon(small_16);
            let _ = DestroyIcon(big_16);
        }
    }
}
