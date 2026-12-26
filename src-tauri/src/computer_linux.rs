//! Linux computer-use backend.
//!
//! - On Wayland: returns explicit, honest errors because compositors block
//!   direct screen reads and input injection without desktop portals.
//! - On X11: captures PNG via GTK root window pixbuf and performs active-window
//!   inspection and input injection through runtime `dlopen` of `libX11.so.6`
//!   and `libXtst.so.6` (zero new `.deb` dependencies).
#![cfg(target_os = "linux")]

use std::ffi::{c_char, c_int, c_long, c_uchar, c_uint, c_ulong, c_void, CString};
use std::fs;
use std::ptr;

use gtk::gdk_pixbuf::InterpType;

use crate::computer_use::{screenshot_scale, ForegroundApp, SCREENSHOT_MAX_BYTES};
use crate::platform;

const WAYLAND_SCREENSHOT_ERR: &str =
    "Wayland compositors block direct screen capture; portal support is not yet wired. Use X11 or your desktop screenshot tool.";
const WAYLAND_INPUT_ERR: &str =
    "Wayland compositors block direct input injection without a RemoteDesktop portal; computer-use input is X11 and Windows only in this beta.";

const RTLD_LAZY: c_int = 1;

extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlclose(handle: *mut c_void) -> c_int;
}

struct DynLib(*mut c_void);

impl DynLib {
    fn open(name: &str) -> Result<Self, String> {
        let cname = CString::new(name).map_err(|_| "invalid library name".to_string())?;
        let ptr = unsafe { dlopen(cname.as_ptr(), RTLD_LAZY) };
        if ptr.is_null() {
            Err(format!("could not load {name}"))
        } else {
            Ok(Self(ptr))
        }
    }

    unsafe fn sym<T: Copy>(&self, name: &str) -> Result<T, String> {
        let cname = CString::new(name).map_err(|_| "invalid symbol name".to_string())?;
        let ptr = dlsym(self.0, cname.as_ptr());
        if ptr.is_null() {
            Err(format!("missing symbol {name}"))
        } else {
            Ok(std::mem::transmute_copy(&ptr))
        }
    }
}

impl Drop for DynLib {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                dlclose(self.0);
            }
        }
    }
}

type XOpenDisplayFn = unsafe extern "C" fn(*const c_char) -> *mut c_void;
type XCloseDisplayFn = unsafe extern "C" fn(*mut c_void) -> c_int;
type XFlushFn = unsafe extern "C" fn(*mut c_void) -> c_int;
type XDefaultRootWindowFn = unsafe extern "C" fn(*mut c_void) -> c_ulong;
type XInternAtomFn = unsafe extern "C" fn(*mut c_void, *const c_char, c_int) -> c_ulong;
type XGetWindowPropertyFn = unsafe extern "C" fn(
    *mut c_void,
    c_ulong,
    c_ulong,
    c_long,
    c_long,
    c_int,
    c_ulong,
    *mut c_ulong,
    *mut c_int,
    *mut c_ulong,
    *mut c_ulong,
    *mut *mut c_uchar,
) -> c_int;
type XFreeFn = unsafe extern "C" fn(*mut c_void) -> c_int;
type XStringToKeysymFn = unsafe extern "C" fn(*const c_char) -> c_ulong;
type XKeysymToKeycodeFn = unsafe extern "C" fn(*mut c_void, c_ulong) -> c_uchar;
#[repr(C)]
struct XkbStateRec {
    group: c_uchar,
    _pad: c_uchar,
    _rest: [u16; 15],
}

const XKB_USE_CORE_KBD: c_uint = 0x0100;

type XDisplayKeycodesFn = unsafe extern "C" fn(*mut c_void, *mut c_int, *mut c_int) -> c_int;
type XkbKeycodeToKeysymFn = unsafe extern "C" fn(*mut c_void, c_uchar, c_uint, c_uint) -> c_ulong;
type XkbGetStateFn = unsafe extern "C" fn(*mut c_void, c_uint, *mut XkbStateRec) -> c_int;
type XTestFakeMotionEventFn =
    unsafe extern "C" fn(*mut c_void, c_int, c_int, c_int, c_ulong) -> c_int;
type XTestFakeButtonEventFn = unsafe extern "C" fn(*mut c_void, c_uint, c_int, c_ulong) -> c_int;
type XTestFakeKeyEventFn = unsafe extern "C" fn(*mut c_void, c_uint, c_int, c_ulong) -> c_int;

/// Captures the X11 root window as PNG, downscaled to fit
/// `SCREENSHOT_MAX_BYTES`; returns the PNG and the downscale factor.
pub fn capture_screen_png() -> Result<(Vec<u8>, u32), String> {
    if platform::is_wayland_session() {
        return Err(WAYLAND_SCREENSHOT_ERR.to_string());
    }
    platform::on_main(|| {
        let Some(root) =
            gtk::gdk::Display::default().and_then(|display| display.default_screen().root_window())
        else {
            return Err("no display available to capture".to_string());
        };
        use gtk::gdk::prelude::WindowExtManual;
        let (_x, _y, width, height) = root.geometry();
        let Some(pixbuf) = root.pixbuf(0, 0, width, height) else {
            return Err(WAYLAND_SCREENSHOT_ERR.to_string());
        };
        let (full_w, full_h) = (pixbuf.width().max(1) as u32, pixbuf.height().max(1) as u32);
        let factor = screenshot_scale(full_w, full_h, SCREENSHOT_MAX_BYTES);
        let pixbuf = if factor > 1 {
            let scaled_w = full_w.div_ceil(factor) as i32;
            let scaled_h = full_h.div_ceil(factor) as i32;
            pixbuf
                .scale_simple(scaled_w, scaled_h, InterpType::Bilinear)
                .ok_or_else(|| "screenshot downscale failed".to_string())?
        } else {
            pixbuf
        };
        pixbuf
            .save_to_bufferv("png", &[])
            .map(|png| (png, factor))
            .map_err(|error| format!("PNG encode failed: {error}"))
    })
    .unwrap_or_else(|| Err("display was not reachable for capture".to_string()))
}

fn read_cardinal_prop(
    display: *mut c_void,
    window: c_ulong,
    atom_name: &str,
    x_intern: XInternAtomFn,
    x_get_prop: XGetWindowPropertyFn,
    x_free: XFreeFn,
) -> Option<u64> {
    let cname = CString::new(atom_name).ok()?;
    unsafe {
        let atom = x_intern(display, cname.as_ptr(), 1);
        if atom == 0 {
            return None;
        }
        let mut actual_type: c_ulong = 0;
        let mut actual_format: c_int = 0;
        let mut nitems: c_ulong = 0;
        let mut bytes_after: c_ulong = 0;
        let mut prop: *mut c_uchar = ptr::null_mut();
        let status = x_get_prop(
            display,
            window,
            atom,
            0,
            1,
            0,
            0,
            &mut actual_type,
            &mut actual_format,
            &mut nitems,
            &mut bytes_after,
            &mut prop,
        );
        if status != 0 || prop.is_null() || nitems == 0 {
            if !prop.is_null() {
                x_free(prop as *mut c_void);
            }
            return None;
        }
        let value = match actual_format {
            32 => *(prop as *const c_ulong) as u64,
            _ => 0,
        };
        x_free(prop as *mut c_void);
        if value == 0 {
            None
        } else {
            Some(value)
        }
    }
}

fn proc_is_root(pid: u64) -> bool {
    let Ok(status) = fs::read_to_string(format!("/proc/{pid}/status")) else {
        return true; // fail closed
    };
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            let real_uid = rest.split_whitespace().next().unwrap_or("0");
            return real_uid == "0";
        }
    }
    true
}

pub fn foreground_app_info() -> Result<ForegroundApp, String> {
    if platform::is_wayland_session() {
        return Err(WAYLAND_INPUT_ERR.to_string());
    }
    let x11 = DynLib::open("libX11.so.6")?;
    unsafe {
        let open: XOpenDisplayFn = x11.sym("XOpenDisplay")?;
        let close: XCloseDisplayFn = x11.sym("XCloseDisplay")?;
        let root_fn: XDefaultRootWindowFn = x11.sym("XDefaultRootWindow")?;
        let intern: XInternAtomFn = x11.sym("XInternAtom")?;
        let get_prop: XGetWindowPropertyFn = x11.sym("XGetWindowProperty")?;
        let free: XFreeFn = x11.sym("XFree")?;

        let display = open(ptr::null());
        if display.is_null() {
            return Err("could not open X11 display".to_string());
        }
        let root = root_fn(display);
        let active =
            read_cardinal_prop(display, root, "_NET_ACTIVE_WINDOW", intern, get_prop, free);
        let pid = active.and_then(|win| {
            read_cardinal_prop(
                display,
                win as c_ulong,
                "_NET_WM_PID",
                intern,
                get_prop,
                free,
            )
        });
        close(display);

        let Some(pid) = pid else {
            return Ok(ForegroundApp {
                process_name: "unknown".to_string(),
                elevated: true,
                pid: None,
            });
        };
        let elevated = proc_is_root(pid);
        let pid = u32::try_from(pid).ok();
        let process_name = pid.map_or_else(|| "unknown".to_string(), process_identity);
        Ok(ForegroundApp {
            process_name,
            elevated,
            pid,
        })
    }
}

/// Lowercased name of process `pid`, or "unknown" when it cannot be read.
/// The executable basename comes from `/proc/<pid>/exe` because `comm` is
/// cut at 15 bytes; `comm` is the fallback when the link cannot be read.
pub(crate) fn process_identity(pid: u32) -> String {
    if let Ok(path) = fs::read_link(format!("/proc/{pid}/exe")) {
        if let Some(name) = path.file_name() {
            let name = name.to_string_lossy().to_ascii_lowercase();
            if !name.is_empty() {
                return name;
            }
        }
    }
    fs::read_to_string(format!("/proc/{pid}/comm"))
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_else(|_| "unknown".to_string())
}

fn with_xtest<T>(
    f: impl FnOnce(*mut c_void, &DynLib, &DynLib) -> Result<T, String>,
) -> Result<T, String> {
    if platform::is_wayland_session() {
        return Err(WAYLAND_INPUT_ERR.to_string());
    }
    let x11 = DynLib::open("libX11.so.6")?;
    let xtst = DynLib::open("libXtst.so.6")?;
    unsafe {
        let open: XOpenDisplayFn = x11.sym("XOpenDisplay")?;
        let close: XCloseDisplayFn = x11.sym("XCloseDisplay")?;
        let flush: XFlushFn = x11.sym("XFlush")?;
        let display = open(ptr::null());
        if display.is_null() {
            return Err("could not open X11 display".to_string());
        }
        let res = f(display, &x11, &xtst);
        flush(display);
        close(display);
        res
    }
}

pub fn mouse_move(x: i32, y: i32) -> Result<(), String> {
    with_xtest(|display, _x11, xtst| unsafe {
        let motion: XTestFakeMotionEventFn = xtst.sym("XTestFakeMotionEvent")?;
        motion(display, -1, x, y, 0);
        Ok(())
    })
}

pub fn mouse_click(x: i32, y: i32, button: &str, double: bool) -> Result<(), String> {
    let code: c_uint = match button {
        "left" => 1,
        "middle" => 2,
        "right" => 3,
        _ => return Err(format!("unsupported mouse button: {button}")),
    };
    with_xtest(|display, _x11, xtst| unsafe {
        let motion: XTestFakeMotionEventFn = xtst.sym("XTestFakeMotionEvent")?;
        let btn: XTestFakeButtonEventFn = xtst.sym("XTestFakeButtonEvent")?;
        motion(display, -1, x, y, 0);
        let rounds = if double { 2 } else { 1 };
        for _ in 0..rounds {
            btn(display, code, 1, 0);
            btn(display, code, 0, 0);
        }
        Ok(())
    })
}

pub fn mouse_scroll(delta: i32) -> Result<(), String> {
    let code: c_uint = if delta >= 0 { 4 } else { 5 };
    let steps = delta.unsigned_abs().clamp(1, 20);
    with_xtest(|display, _x11, xtst| unsafe {
        let btn: XTestFakeButtonEventFn = xtst.sym("XTestFakeButtonEvent")?;
        for _ in 0..steps {
            btn(display, code, 1, 0);
            btn(display, code, 0, 0);
        }
        Ok(())
    })
}

fn keysym_for_name(name: &str) -> Option<&'static str> {
    match name.trim().to_ascii_lowercase().as_str() {
        "ctrl" | "control" => Some("Control_L"),
        "alt" | "menu" => Some("Alt_L"),
        "shift" => Some("Shift_L"),
        "enter" | "return" => Some("Return"),
        "tab" => Some("Tab"),
        "esc" | "escape" => Some("Escape"),
        "space" => Some("space"),
        "backspace" => Some("BackSpace"),
        "delete" | "del" => Some("Delete"),
        "home" => Some("Home"),
        "end" => Some("End"),
        "pageup" | "pgup" => Some("Page_Up"),
        "pagedown" | "pgdn" => Some("Page_Down"),
        "up" => Some("Up"),
        "down" => Some("Down"),
        "left" => Some("Left"),
        "right" => Some("Right"),
        _ => None,
    }
}

/// Maps printable ASCII characters to `(X11 keysym name, needs_shift)`.
pub fn ascii_keysym(ch: char) -> Option<(&'static str, bool)> {
    match ch {
        'a' => Some(("a", false)),
        'b' => Some(("b", false)),
        'c' => Some(("c", false)),
        'd' => Some(("d", false)),
        'e' => Some(("e", false)),
        'f' => Some(("f", false)),
        'g' => Some(("g", false)),
        'h' => Some(("h", false)),
        'i' => Some(("i", false)),
        'j' => Some(("j", false)),
        'k' => Some(("k", false)),
        'l' => Some(("l", false)),
        'm' => Some(("m", false)),
        'n' => Some(("n", false)),
        'o' => Some(("o", false)),
        'p' => Some(("p", false)),
        'q' => Some(("q", false)),
        'r' => Some(("r", false)),
        's' => Some(("s", false)),
        't' => Some(("t", false)),
        'u' => Some(("u", false)),
        'v' => Some(("v", false)),
        'w' => Some(("w", false)),
        'x' => Some(("x", false)),
        'y' => Some(("y", false)),
        'z' => Some(("z", false)),
        'A' => Some(("A", true)),
        'B' => Some(("B", true)),
        'C' => Some(("C", true)),
        'D' => Some(("D", true)),
        'E' => Some(("E", true)),
        'F' => Some(("F", true)),
        'G' => Some(("G", true)),
        'H' => Some(("H", true)),
        'I' => Some(("I", true)),
        'J' => Some(("J", true)),
        'K' => Some(("K", true)),
        'L' => Some(("L", true)),
        'M' => Some(("M", true)),
        'N' => Some(("N", true)),
        'O' => Some(("O", true)),
        'P' => Some(("P", true)),
        'Q' => Some(("Q", true)),
        'R' => Some(("R", true)),
        'S' => Some(("S", true)),
        'T' => Some(("T", true)),
        'U' => Some(("U", true)),
        'V' => Some(("V", true)),
        'W' => Some(("W", true)),
        'X' => Some(("X", true)),
        'Y' => Some(("Y", true)),
        'Z' => Some(("Z", true)),
        '0' => Some(("0", false)),
        '1' => Some(("1", false)),
        '2' => Some(("2", false)),
        '3' => Some(("3", false)),
        '4' => Some(("4", false)),
        '5' => Some(("5", false)),
        '6' => Some(("6", false)),
        '7' => Some(("7", false)),
        '8' => Some(("8", false)),
        '9' => Some(("9", false)),
        '\n' => Some(("Return", false)),
        '\t' => Some(("Tab", false)),
        ' ' => Some(("space", false)),
        '.' => Some(("period", false)),
        ',' => Some(("comma", false)),
        '/' => Some(("slash", false)),
        '\\' => Some(("backslash", false)),
        ':' => Some(("colon", true)),
        ';' => Some(("semicolon", false)),
        '@' => Some(("at", true)),
        '!' => Some(("exclam", true)),
        '?' => Some(("question", true)),
        '-' => Some(("minus", false)),
        '_' => Some(("underscore", true)),
        '+' => Some(("plus", true)),
        '=' => Some(("equal", false)),
        '[' => Some(("bracketleft", false)),
        ']' => Some(("bracketright", false)),
        '{' => Some(("braceleft", true)),
        '}' => Some(("braceright", true)),
        '(' => Some(("parenleft", true)),
        ')' => Some(("parenright", true)),
        '"' => Some(("quotedbl", true)),
        '\'' => Some(("apostrophe", false)),
        '`' => Some(("grave", false)),
        '~' => Some(("asciitilde", true)),
        '#' => Some(("numbersign", true)),
        '$' => Some(("dollar", true)),
        '%' => Some(("percent", true)),
        '^' => Some(("asciicircum", true)),
        '&' => Some(("ampersand", true)),
        '*' => Some(("asterisk", true)),
        '<' => Some(("less", true)),
        '>' => Some(("greater", true)),
        '|' => Some(("bar", true)),
        _ => None,
    }
}

/// Modifiers required to produce a keysym on the active X11 layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct X11KeyMods {
    pub shift: bool,
    pub altgr: bool,
}

/// Resolves `target_keysym` against a `[level0, level1, level2, level3]`
/// keymap table where level 1 uses Shift and levels 2/3 use AltGr.
pub(crate) fn resolve_x11_key_chord(
    table: &[(u8, [u64; 4])],
    target_keysym: u64,
) -> Option<(u8, X11KeyMods)> {
    if target_keysym == 0 {
        return None;
    }
    for level in 0..4 {
        for &(keycode, syms) in table {
            if syms[level] == target_keysym {
                return Some((
                    keycode,
                    X11KeyMods {
                        shift: level == 1 || level == 3,
                        altgr: level == 2 || level == 3,
                    },
                ));
            }
        }
    }
    None
}

/// Whether every modifier required by `mods` has a live keycode on the active
/// X11 display. Prevents silently dropping AltGr or Shift and typing the base key.
pub(crate) fn chord_can_be_emitted(mods: X11KeyMods, shift_code: u8, altgr_code: u8) -> bool {
    (!mods.shift || shift_code != 0) && (!mods.altgr || altgr_code != 0)
}

fn char_to_x11_keysym(ch: char) -> Option<u64> {
    match ch {
        '\n' => Some(0xff0d),
        '\t' => Some(0xff09),
        '€' => Some(0x20ac),
        c if matches!(c as u32, 0x0020..=0x007e | 0x00a0..=0x00ff) => Some(c as u64),
        c if !c.is_ascii() => Some(0x0100_0000 | (c as u64)),
        _ => None,
    }
}

/// Lowercase hexadecimal Unicode code point digits for `Ctrl+Shift+U` input.
pub fn unicode_hex_digits(ch: char) -> Vec<char> {
    format!("{:x}", ch as u32).chars().collect()
}

pub fn type_text(text: &str) -> Result<(), String> {
    with_xtest(|display, x11, xtst| unsafe {
        let str_to_sym: XStringToKeysymFn = x11.sym("XStringToKeysym")?;
        let sym_to_code: XKeysymToKeycodeFn = x11.sym("XKeysymToKeycode")?;
        let fake_key: XTestFakeKeyEventFn = xtst.sym("XTestFakeKeyEvent")?;
        let shift_code = sym_to_code(display, str_to_sym(c"Shift_L".as_ptr()));
        let altgr_code = match sym_to_code(display, 0xfe03) {
            0 => sym_to_code(display, 0xff7e),
            code => code,
        };
        let ctrl_code = sym_to_code(display, str_to_sym(c"Control_L".as_ptr()));
        let u_code = sym_to_code(display, str_to_sym(c"u".as_ptr()));
        let return_code = sym_to_code(display, str_to_sym(c"Return".as_ptr()));

        let active_group: c_uint = match x11.sym::<XkbGetStateFn>("XkbGetState") {
            Ok(get_state) => {
                let mut state: XkbStateRec = std::mem::zeroed();
                if get_state(display, XKB_USE_CORE_KBD, &mut state) == 0 {
                    c_uint::from(state.group.min(3))
                } else {
                    0
                }
            }
            Err(_) => 0,
        };

        let keymap = match (
            x11.sym::<XDisplayKeycodesFn>("XDisplayKeycodes"),
            x11.sym::<XkbKeycodeToKeysymFn>("XkbKeycodeToKeysym"),
        ) {
            (Ok(display_keycodes), Ok(xkb_to_sym)) => {
                let mut min_kc: c_int = 0;
                let mut max_kc: c_int = 0;
                display_keycodes(display, &mut min_kc, &mut max_kc);
                let lo = min_kc.clamp(8, 255) as u8;
                let hi = max_kc.clamp(lo as c_int, 255) as u8;
                let mut table = Vec::with_capacity((hi - lo) as usize + 1);
                for kc in lo..=hi {
                    #[allow(clippy::unnecessary_cast)]
                    let syms = [
                        xkb_to_sym(display, kc, active_group, 0) as u64,
                        xkb_to_sym(display, kc, active_group, 1) as u64,
                        xkb_to_sym(display, kc, active_group, 2) as u64,
                        xkb_to_sym(display, kc, active_group, 3) as u64,
                    ];
                    table.push((kc, syms));
                }
                table
            }
            _ => Vec::new(),
        };

        for ch in text.chars() {
            if let Some((code, mods)) = char_to_x11_keysym(ch)
                .and_then(|sym| resolve_x11_key_chord(&keymap, sym))
                .filter(|&(_, mods)| chord_can_be_emitted(mods, shift_code, altgr_code))
            {
                if mods.altgr {
                    fake_key(display, altgr_code as c_uint, 1, 0);
                }
                if mods.shift {
                    fake_key(display, shift_code as c_uint, 1, 0);
                }
                fake_key(display, code as c_uint, 1, 0);
                fake_key(display, code as c_uint, 0, 0);
                if mods.shift {
                    fake_key(display, shift_code as c_uint, 0, 0);
                }
                if mods.altgr {
                    fake_key(display, altgr_code as c_uint, 0, 0);
                }
                continue;
            }
            if let Some((sym_name, needs_shift)) = ascii_keysym(ch) {
                if needs_shift && shift_code == 0 {
                    continue;
                }
                let Ok(csym) = CString::new(sym_name) else {
                    continue;
                };
                let code = sym_to_code(display, str_to_sym(csym.as_ptr()));
                if code == 0 {
                    continue;
                }
                if needs_shift {
                    fake_key(display, shift_code as c_uint, 1, 0);
                }
                fake_key(display, code as c_uint, 1, 0);
                fake_key(display, code as c_uint, 0, 0);
                if needs_shift {
                    fake_key(display, shift_code as c_uint, 0, 0);
                }
            } else if !ch.is_ascii()
                && ctrl_code != 0
                && shift_code != 0
                && u_code != 0
                && return_code != 0
            {
                // Standard GTK/IBus X11 Unicode sequence: Ctrl+Shift+U, hex digits, Return.
                fake_key(display, ctrl_code as c_uint, 1, 0);
                fake_key(display, shift_code as c_uint, 1, 0);
                fake_key(display, u_code as c_uint, 1, 0);
                fake_key(display, u_code as c_uint, 0, 0);
                fake_key(display, shift_code as c_uint, 0, 0);
                fake_key(display, ctrl_code as c_uint, 0, 0);
                for digit in unicode_hex_digits(ch) {
                    let Ok(csym) = CString::new(digit.to_string()) else {
                        continue;
                    };
                    let code = sym_to_code(display, str_to_sym(csym.as_ptr()));
                    if code != 0 {
                        fake_key(display, code as c_uint, 1, 0);
                        fake_key(display, code as c_uint, 0, 0);
                    }
                }
                fake_key(display, return_code as c_uint, 1, 0);
                fake_key(display, return_code as c_uint, 0, 0);
            }
        }
        Ok(())
    })
}

pub fn key_press(combo: &str) -> Result<(), String> {
    with_xtest(|display, x11, xtst| unsafe {
        let str_to_sym: XStringToKeysymFn = x11.sym("XStringToKeysym")?;
        let sym_to_code: XKeysymToKeycodeFn = x11.sym("XKeysymToKeycode")?;
        let fake_key: XTestFakeKeyEventFn = xtst.sym("XTestFakeKeyEvent")?;
        let mut codes = Vec::new();
        for part in combo.split('+') {
            let mapped = if let Some(known) = keysym_for_name(part) {
                known.to_string()
            } else {
                part.trim().to_string()
            };
            let csym = CString::new(mapped).map_err(|_| "invalid key name".to_string())?;
            let sym = str_to_sym(csym.as_ptr());
            let code = sym_to_code(display, sym);
            if code == 0 {
                return Err(format!("unsupported X11 key: {part}"));
            }
            codes.push(code as c_uint);
        }
        if codes.is_empty() {
            return Err("empty key combo".to_string());
        }
        for &code in &codes {
            fake_key(display, code, 1, 0);
        }
        for &code in codes.iter().rev() {
            fake_key(display, code, 0, 0);
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_keysym_covers_letters_and_punctuation() {
        assert_eq!(ascii_keysym('a'), Some(("a", false)));
        assert_eq!(ascii_keysym('A'), Some(("A", true)));
        assert_eq!(ascii_keysym('@'), Some(("at", true)));
        assert_eq!(ascii_keysym('!'), Some(("exclam", true)));
        assert_eq!(ascii_keysym('/'), Some(("slash", false)));
        assert_eq!(ascii_keysym('\n'), Some(("Return", false)));
        assert_eq!(ascii_keysym('é'), None);
    }

    #[test]
    fn unicode_hex_digits_encode_non_ascii_code_points() {
        assert_eq!(unicode_hex_digits('é'), vec!['e', '9']);
        assert_eq!(unicode_hex_digits('ß'), vec!['d', 'f']);
        assert_eq!(unicode_hex_digits('€'), vec!['2', '0', 'a', 'c']);
        assert_eq!(unicode_hex_digits('م'), vec!['6', '4', '5']);
        assert_eq!(unicode_hex_digits('😀'), vec!['1', 'f', '6', '0', '0']);
    }

    // A-15: /proc/<pid>/comm is cut at 15 bytes, so a long executable name
    // must come from /proc/<pid>/exe. Test binaries are "muse_wrapper-<hash>".
    #[test]
    fn process_identity_uses_the_full_executable_name() {
        let exe = std::env::current_exe().expect("current exe");
        let expected = exe
            .file_name()
            .expect("exe file name")
            .to_string_lossy()
            .to_ascii_lowercase();
        assert!(
            expected.len() > 15,
            "test binary name should exceed comm length"
        );
        assert_eq!(process_identity(std::process::id()), expected);
    }

    #[test]
    fn resolve_x11_key_chord_supports_german_qwertz_altgr_and_shift() {
        let chord = |kc, shift, altgr| Some((kc, X11KeyMods { shift, altgr }));
        let table: [(u8, [u64; 4]); 3] = [
            (24, [0x0071, 0x0051, 0x0040, 0]), // q, Q, @
            (16, [0x0037, 0x002f, 0x007b, 0]), // 7, /, {
            (19, [0x0030, 0x003d, 0x007d, 0]), // 0, =, }
        ];
        assert_eq!(
            resolve_x11_key_chord(&table, 0x0040),
            chord(24, false, true)
        );
        assert_eq!(
            resolve_x11_key_chord(&table, 0x002f),
            chord(16, true, false)
        );
        assert_eq!(
            resolve_x11_key_chord(&table, 0x007b),
            chord(16, false, true)
        );
        assert_eq!(
            resolve_x11_key_chord(&table, 0x007d),
            chord(19, false, true)
        );
    }

    #[test]
    fn latin1_keysyms_and_modifier_availability_match_x11_spec() {
        assert_eq!(char_to_x11_keysym('ä'), Some(0x00e4));
        assert_eq!(char_to_x11_keysym('ß'), Some(0x00df));
        assert_eq!(char_to_x11_keysym('é'), Some(0x00e9));
        assert_eq!(char_to_x11_keysym('€'), Some(0x20ac));
        assert_eq!(char_to_x11_keysym('م'), Some(0x0100_0645));

        let chord = |kc, shift, altgr| Some((kc, X11KeyMods { shift, altgr }));
        let table: [(u8, [u64; 4]); 1] = [(48, [0x00e4, 0x00c4, 0, 0])];
        let sym = char_to_x11_keysym('ä').expect("keysym");
        let got = resolve_x11_key_chord(&table, sym);
        assert_eq!(got, chord(48, false, false));

        let altgr = X11KeyMods {
            shift: false,
            altgr: true,
        };
        let shift = X11KeyMods {
            shift: true,
            altgr: false,
        };
        assert!(!chord_can_be_emitted(altgr, 50, 0));
        assert!(!chord_can_be_emitted(shift, 0, 108));
        assert!(chord_can_be_emitted(altgr, 50, 108));
    }
}
