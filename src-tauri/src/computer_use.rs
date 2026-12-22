//! Local computer use policy engine, pure-Rust PNG/Base64 encoders, and MCP
//! tool dispatch.
//!
//! Disabled by default. Levels:
//! - `Off`: zero tools exposed or callable.
//! - `ObserveOnly`: only `computer_screenshot` exposed.
//! - `AskEveryAction`: every input action requires native approval (default Deny).
//! - `TrustedAllowlist`: skips per-action approval only for foreground apps
//!   listed in `allowed_apps`; elevated/root windows are ALWAYS refused.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::config::{ComputerUseConfig, ComputerUseLevel};
use crate::{audit, dialogs};

pub const MAX_TYPE_CHARS: usize = 500;
pub const RATE_LIMIT_MAX: usize = 30;
pub const RATE_LIMIT_WINDOW: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForegroundApp {
    pub process_name: String,
    pub elevated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionGate {
    Proceed,
    Prompt,
    Refuse(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolOutput {
    Text(String),
    ImagePngBase64(String),
}

struct RateLimiter {
    hits: Vec<Instant>,
}

impl RateLimiter {
    fn new() -> Self {
        Self { hits: Vec::new() }
    }

    fn allow(&mut self, now: Instant, max: usize, window: Duration) -> bool {
        self.hits.retain(|at| {
            now.checked_duration_since(*at)
                .is_some_and(|elapsed| elapsed < window)
        });
        if self.hits.len() >= max {
            return false;
        }
        self.hits.push(now);
        true
    }
}

static COMP_RATE: Mutex<Option<RateLimiter>> = Mutex::new(None);

fn check_rate_limit() -> Result<(), String> {
    let mut slot = COMP_RATE.lock().expect("computer use rate limiter lock");
    let limiter = slot.get_or_insert_with(RateLimiter::new);
    if limiter.allow(Instant::now(), RATE_LIMIT_MAX, RATE_LIMIT_WINDOW) {
        Ok(())
    } else {
        Err("rate limit exceeded (max 30 computer use requests per minute)".to_string())
    }
}

pub fn app_is_allowlisted(process_name: &str, allowed_apps: &[String]) -> bool {
    let target = process_name.trim().to_ascii_lowercase();
    if target.is_empty() {
        return false;
    }
    allowed_apps
        .iter()
        .any(|entry| entry.trim().to_ascii_lowercase() == target)
}

/// Pure gating decision for any input action (mouse/keyboard).
pub fn decide_action_gate(
    level: ComputerUseLevel,
    allowed_apps: &[String],
    fg: Option<&ForegroundApp>,
) -> ActionGate {
    match level {
        ComputerUseLevel::Off => ActionGate::Refuse("computer use is disabled"),
        ComputerUseLevel::ObserveOnly => {
            ActionGate::Refuse("input actions are disabled in observe-only mode")
        }
        ComputerUseLevel::AskEveryAction => {
            if let Some(app) = fg {
                if app.elevated {
                    return ActionGate::Refuse("refused to control elevated or root window");
                }
            }
            ActionGate::Prompt
        }
        ComputerUseLevel::TrustedAllowlist => match fg {
            Some(app) if app.elevated => {
                ActionGate::Refuse("refused to control elevated or root window")
            }
            Some(app) if app_is_allowlisted(&app.process_name, allowed_apps) => ActionGate::Proceed,
            _ => ActionGate::Prompt,
        },
    }
}

pub fn tool_definitions(level: ComputerUseLevel) -> Vec<Value> {
    if level == ComputerUseLevel::Off {
        return Vec::new();
    }
    let mut tools = vec![json!({
        "name": "computer_screenshot",
        "description": "Capture the primary screen as a PNG image (X11 and Windows; Wayland returns an explicit restriction error).",
        "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
    })];
    if matches!(
        level,
        ComputerUseLevel::AskEveryAction | ComputerUseLevel::TrustedAllowlist
    ) {
        tools.push(json!({
            "name": "computer_mouse_move",
            "description": "Move the mouse cursor to (x, y) in screen coordinates.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "x": { "type": "integer" },
                    "y": { "type": "integer" }
                },
                "required": ["x", "y"],
                "additionalProperties": false
            }
        }));
        tools.push(json!({
            "name": "computer_mouse_click",
            "description": "Click a mouse button at (x, y).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "x": { "type": "integer" },
                    "y": { "type": "integer" },
                    "button": { "type": "string", "enum": ["left", "right", "middle"], "default": "left" },
                    "double": { "type": "boolean", "default": false }
                },
                "required": ["x", "y"],
                "additionalProperties": false
            }
        }));
        tools.push(json!({
            "name": "computer_mouse_scroll",
            "description": "Scroll vertically by delta_y notches (positive up, negative down).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "delta_y": { "type": "integer" }
                },
                "required": ["delta_y"],
                "additionalProperties": false
            }
        }));
        tools.push(json!({
            "name": "computer_type_text",
            "description": "Type UTF-8 text into the focused window (max 500 chars).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text": { "type": "string" }
                },
                "required": ["text"],
                "additionalProperties": false
            }
        }));
        tools.push(json!({
            "name": "computer_key_press",
            "description": "Press a key or chord such as Enter, Tab, Escape, Ctrl+C, or Alt+Tab.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "combo": { "type": "string" }
                },
                "required": ["combo"],
                "additionalProperties": false
            }
        }));
    }
    tools
}

pub fn handles_tool(name: &str) -> bool {
    matches!(
        name,
        "computer_screenshot"
            | "computer_mouse_move"
            | "computer_mouse_click"
            | "computer_mouse_scroll"
            | "computer_type_text"
            | "computer_key_press"
    )
}

fn gate_input(
    action: &str,
    summary: &str,
    cfg: &ComputerUseConfig,
) -> Result<ForegroundApp, String> {
    let fg = backend_foreground_app().ok();
    let app_label = fg
        .as_ref()
        .map(|app| app.process_name.as_str())
        .unwrap_or("unknown");
    match decide_action_gate(cfg.level, &cfg.allowed_apps, fg.as_ref()) {
        ActionGate::Refuse(reason) => {
            audit::record("computer_use", action, "denied", app_label, reason);
            Err(reason.to_string())
        }
        ActionGate::Prompt => {
            let detail = format!(
                "Action: {action}\nTarget app: {app_label}\nDetails: {summary}\n\nApprove this action?"
            );
            let ok = dialogs::ask_bridge_approval(
                "Rusty Muse computer use approval",
                "Allow local input action?",
                &detail,
            );
            if !ok {
                audit::record(
                    "computer_use",
                    action,
                    "denied",
                    app_label,
                    "user denied approval dialog",
                );
                return Err("user denied computer use action".to_string());
            }
            Ok(fg.unwrap_or(ForegroundApp {
                process_name: "unknown".to_string(),
                elevated: false,
            }))
        }
        ActionGate::Proceed => Ok(fg.unwrap_or(ForegroundApp {
            process_name: "allowlisted".to_string(),
            elevated: false,
        })),
    }
}

pub fn call_tool(name: &str, args: &Value, cfg: &ComputerUseConfig) -> Result<ToolOutput, String> {
    if cfg.level == ComputerUseLevel::Off {
        audit::record("computer_use", name, "denied", "", "computer use is off");
        return Err("computer use is disabled".to_string());
    }
    if let Err(reason) = check_rate_limit() {
        audit::record("computer_use", name, "rejected", "", &reason);
        return Err(reason);
    }

    match name {
        "computer_screenshot" => match backend_capture_png() {
            Ok(png) => {
                let encoded = base64_encode(&png);
                audit::record(
                    "computer_use",
                    "computer_screenshot",
                    "allowed",
                    "screen",
                    &format!("{} bytes png", png.len()),
                );
                Ok(ToolOutput::ImagePngBase64(encoded))
            }
            Err(error) => {
                audit::record(
                    "computer_use",
                    "computer_screenshot",
                    "denied",
                    "screen",
                    &error,
                );
                Err(error)
            }
        },
        "computer_mouse_move" => {
            let x = args
                .get("x")
                .and_then(Value::as_i64)
                .ok_or_else(|| "missing x".to_string())? as i32;
            let y = args
                .get("y")
                .and_then(Value::as_i64)
                .ok_or_else(|| "missing y".to_string())? as i32;
            let fg = gate_input("computer_mouse_move", &format!("move to ({x}, {y})"), cfg)?;
            backend_mouse_move(x, y)?;
            audit::record(
                "computer_use",
                "computer_mouse_move",
                "allowed",
                &fg.process_name,
                &format!("({x}, {y})"),
            );
            Ok(ToolOutput::Text(format!("moved to ({x}, {y})")))
        }
        "computer_mouse_click" => {
            let x = args
                .get("x")
                .and_then(Value::as_i64)
                .ok_or_else(|| "missing x".to_string())? as i32;
            let y = args
                .get("y")
                .and_then(Value::as_i64)
                .ok_or_else(|| "missing y".to_string())? as i32;
            let button = args.get("button").and_then(Value::as_str).unwrap_or("left");
            let double = args.get("double").and_then(Value::as_bool).unwrap_or(false);
            let fg = gate_input(
                "computer_mouse_click",
                &format!("{button} click (double={double}) at ({x}, {y})"),
                cfg,
            )?;
            backend_mouse_click(x, y, button, double)?;
            audit::record(
                "computer_use",
                "computer_mouse_click",
                "allowed",
                &fg.process_name,
                &format!("{button} double={double} ({x}, {y})"),
            );
            Ok(ToolOutput::Text(format!(
                "clicked {button} (double={double}) at ({x}, {y})"
            )))
        }
        "computer_mouse_scroll" => {
            let delta = args
                .get("delta_y")
                .and_then(Value::as_i64)
                .ok_or_else(|| "missing delta_y".to_string())? as i32;
            let fg = gate_input(
                "computer_mouse_scroll",
                &format!("scroll delta_y={delta}"),
                cfg,
            )?;
            backend_mouse_scroll(delta)?;
            audit::record(
                "computer_use",
                "computer_mouse_scroll",
                "allowed",
                &fg.process_name,
                &format!("delta_y={delta}"),
            );
            Ok(ToolOutput::Text(format!("scrolled {delta}")))
        }
        "computer_type_text" => {
            let text = args
                .get("text")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing text".to_string())?;
            let count = text.chars().count();
            if count > MAX_TYPE_CHARS {
                return Err(format!("text exceeds {MAX_TYPE_CHARS} character limit"));
            }
            let fg = gate_input("computer_type_text", &format!("type {count} char(s)"), cfg)?;
            backend_type_text(text)?;
            // Never write typed text contents to the audit log.
            audit::record(
                "computer_use",
                "computer_type_text",
                "allowed",
                &fg.process_name,
                &format!("{count} char(s)"),
            );
            Ok(ToolOutput::Text(format!("typed {count} char(s)")))
        }
        "computer_key_press" => {
            let combo = args
                .get("combo")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing combo".to_string())?;
            let fg = gate_input("computer_key_press", &format!("key combo: {combo}"), cfg)?;
            backend_key_press(combo)?;
            audit::record(
                "computer_use",
                "computer_key_press",
                "allowed",
                &fg.process_name,
                combo,
            );
            Ok(ToolOutput::Text(format!("pressed {combo}")))
        }
        _ => Err(format!("unknown computer use tool: {name}")),
    }
}

#[cfg(windows)]
fn backend_capture_png() -> Result<Vec<u8>, String> {
    crate::computer_windows::capture_screen_png()
}
#[cfg(windows)]
fn backend_foreground_app() -> Result<ForegroundApp, String> {
    crate::computer_windows::foreground_app_info()
}
#[cfg(windows)]
fn backend_mouse_move(x: i32, y: i32) -> Result<(), String> {
    crate::computer_windows::mouse_move(x, y)
}
#[cfg(windows)]
fn backend_mouse_click(x: i32, y: i32, button: &str, double: bool) -> Result<(), String> {
    crate::computer_windows::mouse_click(x, y, button, double)
}
#[cfg(windows)]
fn backend_mouse_scroll(delta: i32) -> Result<(), String> {
    crate::computer_windows::mouse_scroll(delta)
}
#[cfg(windows)]
fn backend_type_text(text: &str) -> Result<(), String> {
    crate::computer_windows::type_text(text)
}
#[cfg(windows)]
fn backend_key_press(combo: &str) -> Result<(), String> {
    crate::computer_windows::key_press(combo)
}

#[cfg(target_os = "linux")]
fn backend_capture_png() -> Result<Vec<u8>, String> {
    crate::computer_linux::capture_screen_png()
}
#[cfg(target_os = "linux")]
fn backend_foreground_app() -> Result<ForegroundApp, String> {
    crate::computer_linux::foreground_app_info()
}
#[cfg(target_os = "linux")]
fn backend_mouse_move(x: i32, y: i32) -> Result<(), String> {
    crate::computer_linux::mouse_move(x, y)
}
#[cfg(target_os = "linux")]
fn backend_mouse_click(x: i32, y: i32, button: &str, double: bool) -> Result<(), String> {
    crate::computer_linux::mouse_click(x, y, button, double)
}
#[cfg(target_os = "linux")]
fn backend_mouse_scroll(delta: i32) -> Result<(), String> {
    crate::computer_linux::mouse_scroll(delta)
}
#[cfg(target_os = "linux")]
fn backend_type_text(text: &str) -> Result<(), String> {
    crate::computer_linux::type_text(text)
}
#[cfg(target_os = "linux")]
fn backend_key_press(combo: &str) -> Result<(), String> {
    crate::computer_linux::key_press(combo)
}

/// Pure-Rust uncompressed DEFLATE-stored PNG encoder (zero external crates).
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub fn encode_rgba_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "image dimensions overflow".to_string())?;
    if rgba.len() != expected {
        return Err("RGBA buffer size does not match dimensions".to_string());
    }

    let stride = width as usize * 4;
    let mut raw = Vec::with_capacity((stride + 1) * height as usize);
    for row in 0..height as usize {
        raw.push(0); // filter type 0 (None)
        let start = row * stride;
        raw.extend_from_slice(&rgba[start..start + stride]);
    }

    // Build zlib stream using uncompressed DEFLATE stored blocks (max 65535 bytes each).
    let mut zlib = Vec::with_capacity(raw.len() + 32);
    zlib.push(0x78);
    zlib.push(0x01);
    let mut offset = 0usize;
    while offset < raw.len() {
        let remaining = raw.len() - offset;
        let len = remaining.min(65_535);
        let is_final = offset + len == raw.len();
        zlib.push(if is_final { 0x01 } else { 0x00 });
        let len_u16 = len as u16;
        let nlen_u16 = !len_u16;
        zlib.extend_from_slice(&len_u16.to_le_bytes());
        zlib.extend_from_slice(&nlen_u16.to_le_bytes());
        zlib.extend_from_slice(&raw[offset..offset + len]);
        offset += len;
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut out = Vec::with_capacity(8 + 25 + zlib.len() + 12 + 12);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.push(8); // bit depth
    ihdr.push(6); // RGBA color type
    ihdr.push(0); // compression
    ihdr.push(0); // filter
    ihdr.push(0); // interlace
    push_chunk(&mut out, *b"IHDR", &ihdr);
    push_chunk(&mut out, *b"IDAT", &zlib);
    push_chunk(&mut out, *b"IEND", &[]);
    Ok(out)
}

fn push_chunk(out: &mut Vec<u8>, chunk_type: [u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(&chunk_type);
    out.extend_from_slice(data);
    let mut crc_buf = Vec::with_capacity(4 + data.len());
    crc_buf.extend_from_slice(&chunk_type);
    crc_buf.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_buf).to_be_bytes());
}

fn adler32(data: &[u8]) -> u32 {
    const MOD_ADLER: u32 = 65_521;
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &byte in data {
        a = (a + u32::from(byte)) % MOD_ADLER;
        b = (b + a) % MOD_ADLER;
    }
    (b << 16) | a
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// Pure-Rust RFC 4648 Base64 encoder.
pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = if chunk.len() > 1 { chunk[1] } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] } else { 0 };
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(((b1 & 0x0F) << 2) | (b2 >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(b2 & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_expose_expected_tools() {
        assert!(tool_definitions(ComputerUseLevel::Off).is_empty());
        assert_eq!(tool_definitions(ComputerUseLevel::ObserveOnly).len(), 1);
        assert_eq!(tool_definitions(ComputerUseLevel::AskEveryAction).len(), 6);
        assert_eq!(
            tool_definitions(ComputerUseLevel::TrustedAllowlist).len(),
            6
        );
    }

    #[test]
    fn gate_refuses_elevated_and_checks_allowlist() {
        let normal = ForegroundApp {
            process_name: "Notepad.exe".to_string(),
            elevated: false,
        };
        let admin = ForegroundApp {
            process_name: "Notepad.exe".to_string(),
            elevated: true,
        };
        let allowed = vec!["notepad.exe".to_string()];

        assert!(matches!(
            decide_action_gate(ComputerUseLevel::Off, &allowed, Some(&normal)),
            ActionGate::Refuse(_)
        ));
        assert!(matches!(
            decide_action_gate(ComputerUseLevel::ObserveOnly, &allowed, Some(&normal)),
            ActionGate::Refuse(_)
        ));
        assert!(matches!(
            decide_action_gate(ComputerUseLevel::AskEveryAction, &allowed, Some(&admin)),
            ActionGate::Refuse(_)
        ));
        assert!(matches!(
            decide_action_gate(ComputerUseLevel::AskEveryAction, &allowed, Some(&normal)),
            ActionGate::Prompt
        ));
        assert!(matches!(
            decide_action_gate(ComputerUseLevel::TrustedAllowlist, &allowed, Some(&admin)),
            ActionGate::Refuse(_)
        ));
        assert!(matches!(
            decide_action_gate(ComputerUseLevel::TrustedAllowlist, &allowed, Some(&normal)),
            ActionGate::Proceed
        ));
        assert!(matches!(
            decide_action_gate(ComputerUseLevel::TrustedAllowlist, &[], Some(&normal)),
            ActionGate::Prompt
        ));
        assert!(matches!(
            decide_action_gate(ComputerUseLevel::TrustedAllowlist, &allowed, None),
            ActionGate::Prompt
        ));
    }

    #[test]
    fn png_encoder_and_base64_match_known_vectors() {
        let png = encode_rgba_png(1, 1, &[255, 0, 0, 255]).expect("encode 1x1 png");
        assert_eq!(&png[0..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&png[12..16], b"IHDR");
        assert_eq!(u32::from_be_bytes([png[16], png[17], png[18], png[19]]), 1);
        assert_eq!(u32::from_be_bytes([png[20], png[21], png[22], png[23]]), 1);
        assert_eq!(&png[png.len() - 8..png.len() - 4], b"IEND");

        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }
}
