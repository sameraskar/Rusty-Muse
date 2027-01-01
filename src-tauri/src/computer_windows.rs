//! Windows computer-use backend (GDI screenshot, fail-closed elevation check,
//! and SendInput mouse/keyboard controls).
//!
//! Scope decision (v1.2): capture and mouse coordinate mapping intentionally
//! target the primary monitor only (`SM_CXSCREEN` / `SM_CYSCREEN`). Secondary
//! monitors are out of scope for this release.
#![cfg(windows)]

use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, HWND};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC,
    HGDIOBJ, SRCCOPY,
};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::Threading::{
    GetExitCodeProcess, GetProcessTimes, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
    MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEINPUT, VIRTUAL_KEY, VK_BACK, VK_CONTROL,
    VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN,
    VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetSystemMetrics, GetWindowThreadProcessId, SM_CXSCREEN, SM_CYSCREEN,
};

use crate::computer_use::{
    downscale_rgba, encode_rgba_png, screenshot_scale, ForegroundApp, SCREENSHOT_MAX_BYTES,
};

/// Captures the primary screen as PNG, downscaled to fit
/// `SCREENSHOT_MAX_BYTES`; returns the PNG and the downscale factor.
pub fn capture_screen_png() -> Result<(Vec<u8>, u32), String> {
    unsafe {
        let width = GetSystemMetrics(SM_CXSCREEN);
        let height = GetSystemMetrics(SM_CYSCREEN);
        if width <= 0 || height <= 0 {
            return Err("primary screen reported no size".to_string());
        }
        let screen: HDC = GetDC(None);
        if screen.is_invalid() {
            return Err("could not obtain screen device context".to_string());
        }
        let memory = CreateCompatibleDC(Some(screen));
        if memory.is_invalid() {
            ReleaseDC(None, screen);
            return Err("could not create memory device context".to_string());
        }
        let bitmap: HBITMAP = CreateCompatibleBitmap(screen, width, height);
        if bitmap.is_invalid() {
            let _ = DeleteDC(memory);
            ReleaseDC(None, screen);
            return Err("could not create capture bitmap".to_string());
        }
        let prev = SelectObject(memory, HGDIOBJ(bitmap.0));
        let copied = BitBlt(memory, 0, 0, width, height, Some(screen), 0, 0, SRCCOPY);
        SelectObject(memory, prev);
        if copied.is_err() {
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
            let _ = DeleteDC(memory);
            ReleaseDC(None, screen);
            return Err("screen BitBlt failed".to_string());
        }

        let mut bgra = vec![0u8; (width as usize) * (height as usize) * 4];
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = width;
        info.bmiHeader.biHeight = -height; // top-down scanlines
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB.0;

        let lines = GetDIBits(
            memory,
            bitmap,
            0,
            height as u32,
            Some(bgra.as_mut_ptr() as *mut core::ffi::c_void),
            &mut info,
            DIB_RGB_COLORS,
        );
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);
        if lines == 0 {
            return Err("GetDIBits returned zero lines".to_string());
        }
        // Convert BGRA -> RGBA.
        for px in bgra.chunks_exact_mut(4) {
            px.swap(0, 2);
            px[3] = 255;
        }
        let (width, height) = (width as u32, height as u32);
        let factor = screenshot_scale(width, height, SCREENSHOT_MAX_BYTES);
        if factor > 1 {
            let (w, h, small) = downscale_rgba(width, height, &bgra, factor);
            return encode_rgba_png(w, h, &small).map(|png| (png, factor));
        }
        encode_rgba_png(width, height, &bgra).map(|png| (png, 1))
    }
}

/// Identifies the active foreground process and whether it is elevated.
/// Fails closed (`elevated = true`) whenever process or token inspection fails.
pub fn foreground_app_info() -> Result<ForegroundApp, String> {
    unsafe {
        let hwnd: HWND = GetForegroundWindow();
        if hwnd.0.is_null() {
            return Err("no foreground window".to_string());
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return Ok(ForegroundApp {
                process_name: "unknown".to_string(),
                elevated: true,
                pid: None,
            });
        }
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return Ok(ForegroundApp {
                process_name: "protected".to_string(),
                elevated: true,
                pid: Some(pid),
            });
        };
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let process_name = if QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok()
        {
            let full = String::from_utf16_lossy(&buf[..len as usize]);
            full.rsplit(['\\', '/'])
                .next()
                .unwrap_or(&full)
                .to_ascii_lowercase()
        } else {
            "unknown".to_string()
        };

        let mut token = HANDLE::default();
        let elevated = if OpenProcessToken(process, TOKEN_QUERY, &mut token).is_ok() {
            let mut elevation = TOKEN_ELEVATION::default();
            let mut ret_len = 0u32;
            let ok = GetTokenInformation(
                token,
                TokenElevation,
                Some(&mut elevation as *mut TOKEN_ELEVATION as *mut core::ffi::c_void),
                std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                &mut ret_len,
            )
            .is_ok();
            let _ = CloseHandle(token);
            if ok {
                elevation.TokenIsElevated != 0
            } else {
                true
            }
        } else {
            true
        };
        let _ = CloseHandle(process);
        Ok(ForegroundApp {
            process_name,
            elevated,
            pid: Some(pid),
        })
    }
}

/// Creation time of a live process as a FILETIME tick count, or `None` when
/// the process has exited or cannot be opened. A PID with a different
/// creation time is a different process (the OS reused the number).
pub fn process_start_time(pid: u32) -> Option<u64> {
    const STILL_ACTIVE: u32 = 259;
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return None;
        };
        let mut code = 0u32;
        let running = GetExitCodeProcess(process, &mut code).is_ok() && code == STILL_ACTIVE;
        let mut created = FILETIME::default();
        let mut exited = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        let timed = GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user);
        let _ = CloseHandle(process);
        if running && timed.is_ok() {
            let high = u64::from(created.dwHighDateTime);
            let low = u64::from(created.dwLowDateTime);
            Some((high << 32) | low)
        } else {
            None
        }
    }
}

fn send_inputs(inputs: &[INPUT]) -> Result<(), String> {
    let sent = unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent != inputs.len() as u32 {
        return Err("SendInput did not inject all events".to_string());
    }
    Ok(())
}

fn abs_coords(x: i32, y: i32) -> Result<(i32, i32), String> {
    let w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    if w <= 1 || h <= 1 {
        return Err("screen size unavailable".to_string());
    }
    let nx = ((x.clamp(0, w - 1) as i64) * 65_535) / (w - 1) as i64;
    let ny = ((y.clamp(0, h - 1) as i64) * 65_535) / (h - 1) as i64;
    Ok((nx as i32, ny as i32))
}

pub fn mouse_move(x: i32, y: i32) -> Result<(), String> {
    let (dx, dy) = abs_coords(x, y)?;
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE,
                ..Default::default()
            },
        },
    };
    send_inputs(&[input])
}

pub fn mouse_click(x: i32, y: i32, button: &str, double: bool) -> Result<(), String> {
    mouse_move(x, y)?;
    let (down, up) = match button {
        "left" => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
        "right" => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        "middle" => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
        _ => return Err(format!("unsupported mouse button: {button}")),
    };
    let rounds = if double { 2 } else { 1 };
    for _ in 0..rounds {
        let events = [
            INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dwFlags: down,
                        ..Default::default()
                    },
                },
            },
            INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dwFlags: up,
                        ..Default::default()
                    },
                },
            },
        ];
        send_inputs(&events)?;
    }
    Ok(())
}

pub fn mouse_scroll(delta: i32) -> Result<(), String> {
    let wheel = delta.saturating_mul(120);
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                mouseData: wheel as u32,
                dwFlags: MOUSEEVENTF_WHEEL,
                ..Default::default()
            },
        },
    };
    send_inputs(&[input])
}

pub fn type_text(text: &str) -> Result<(), String> {
    let mut events = Vec::with_capacity(text.len() * 2);
    for unit in text.encode_utf16() {
        events.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wScan: unit,
                    dwFlags: KEYEVENTF_UNICODE,
                    ..Default::default()
                },
            },
        });
        events.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wScan: unit,
                    dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                    ..Default::default()
                },
            },
        });
    }
    send_inputs(&events)
}

fn parse_vk(name: &str) -> Option<VIRTUAL_KEY> {
    match name.trim().to_ascii_lowercase().as_str() {
        "ctrl" | "control" => Some(VK_CONTROL),
        "alt" | "menu" => Some(VK_MENU),
        "shift" => Some(VK_SHIFT),
        "enter" | "return" => Some(VK_RETURN),
        "tab" => Some(VK_TAB),
        "esc" | "escape" => Some(VK_ESCAPE),
        "space" => Some(VK_SPACE),
        "backspace" => Some(VK_BACK),
        "delete" | "del" => Some(VK_DELETE),
        "home" => Some(VK_HOME),
        "end" => Some(VK_END),
        "pageup" | "pgup" => Some(VK_PRIOR),
        "pagedown" | "pgdn" => Some(VK_NEXT),
        "up" => Some(VK_UP),
        "down" => Some(VK_DOWN),
        "left" => Some(VK_LEFT),
        "right" => Some(VK_RIGHT),
        single if single.len() == 1 => {
            let byte = single.as_bytes()[0];
            if byte.is_ascii_alphanumeric() {
                Some(VIRTUAL_KEY(u16::from(byte.to_ascii_uppercase())))
            } else {
                None
            }
        }
        _ => None,
    }
}

pub fn key_press(combo: &str) -> Result<(), String> {
    let mut keys = Vec::new();
    for part in combo.split('+') {
        let vk = parse_vk(part).ok_or_else(|| format!("unsupported key: {part}"))?;
        keys.push(vk);
    }
    if keys.is_empty() {
        return Err("empty key combo".to_string());
    }
    let mut events = Vec::with_capacity(keys.len() * 2);
    for &vk in &keys {
        events.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    ..Default::default()
                },
            },
        });
    }
    for &vk in keys.iter().rev() {
        events.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    dwFlags: KEYEVENTF_KEYUP,
                    ..Default::default()
                },
            },
        });
    }
    send_inputs(&events)
}
