//! Screenshot to the clipboard. Windows capture; the Linux twin lives in
//! `platform/linux.rs`.

#![cfg(windows)]

use windows::Win32::Foundation::{HANDLE, HGLOBAL};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC,
    HGDIOBJ, SRCCOPY,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::CF_DIB;
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

// GlobalFree was dropped from the windows 0.62 bindings, so declare it against
// kernel32 directly.
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GlobalFree(hmem: HGLOBAL) -> HGLOBAL;
}

/// Full primary screen, as a CF_DIB bitmap on the clipboard, so it pastes
/// straight into a web composer.
pub fn capture_primary_to_clipboard() -> Result<(), String> {
    unsafe { capture() }
}

unsafe fn capture() -> Result<(), String> {
    let width = GetSystemMetrics(SM_CXSCREEN);
    let height = GetSystemMetrics(SM_CYSCREEN);
    if width <= 0 || height <= 0 {
        return Err("the primary screen reported no size".to_string());
    }

    let screen: HDC = GetDC(None);
    if screen.is_invalid() {
        return Err("could not obtain a screen device context".to_string());
    }
    let memory = CreateCompatibleDC(Some(screen));
    if memory.is_invalid() {
        ReleaseDC(None, screen);
        return Err("could not create a memory device context".to_string());
    }
    let bitmap: HBITMAP = CreateCompatibleBitmap(screen, width, height);
    if bitmap.is_invalid() {
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);
        return Err("could not create the capture bitmap".to_string());
    }

    let previous = SelectObject(memory, HGDIOBJ(bitmap.0));
    let copied = BitBlt(memory, 0, 0, width, height, Some(screen), 0, 0, SRCCOPY);
    SelectObject(memory, previous);
    if copied.is_err() {
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);
        return Err("could not copy the screen into the capture bitmap".to_string());
    }

    let stride = width as usize * 4;
    let pixel_bytes = stride * height as usize;
    let mut pixels = vec![0u8; pixel_bytes];
    let mut info: BITMAPINFO = std::mem::zeroed();
    info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = width;
    info.bmiHeader.biHeight = height;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = BI_RGB.0;

    let lines = GetDIBits(
        memory,
        bitmap,
        0,
        height as u32,
        Some(pixels.as_mut_ptr() as *mut core::ffi::c_void),
        &mut info,
        DIB_RGB_COLORS,
    );

    let _ = DeleteObject(HGDIOBJ(bitmap.0));
    let _ = DeleteDC(memory);
    ReleaseDC(None, screen);

    if lines == 0 {
        return Err("could not read the captured pixels".to_string());
    }

    let header_bytes = std::mem::size_of::<BITMAPINFOHEADER>();
    let total = header_bytes + pixel_bytes;
    let global = GlobalAlloc(GMEM_MOVEABLE, total)
        .map_err(|error| format!("could not allocate clipboard memory: {error}"))?;
    let target = GlobalLock(global);
    if target.is_null() {
        let _ = GlobalFree(global);
        return Err("could not lock the clipboard memory".to_string());
    }
    std::ptr::copy_nonoverlapping(
        &info.bmiHeader as *const BITMAPINFOHEADER as *const u8,
        target as *mut u8,
        header_bytes,
    );
    std::ptr::copy_nonoverlapping(
        pixels.as_ptr(),
        (target as *mut u8).add(header_bytes),
        pixel_bytes,
    );
    let _ = GlobalUnlock(global);

    // Another process can hold the clipboard for a few milliseconds at a time.
    // Five tries over a quarter of a second is enough without freezing the UI.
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
                    std::thread::sleep(std::time::Duration::from_millis(60));
                }
            }
        }
    }
    if !opened {
        let _ = GlobalFree(global);
        let error = last_error
            .map(|error| error.to_string())
            .unwrap_or_else(|| "the clipboard stayed locked".to_string());
        return Err(format!("could not open the clipboard: {error}"));
    }
    let result = (|| -> Result<(), String> {
        EmptyClipboard().map_err(|error| format!("could not clear the clipboard: {error}"))?;
        SetClipboardData(CF_DIB.0 as u32, Some(HANDLE(global.0)))
            .map_err(|error| format!("could not place the image on the clipboard: {error}"))?;
        Ok(())
    })();
    let _ = CloseClipboard();

    if result.is_err() {
        let _ = GlobalFree(global);
    }

    result
}
