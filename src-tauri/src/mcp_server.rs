//! Localhost-only Streamable HTTP MCP server (`127.0.0.1:<port>/mcp`).
//!
//! Zero listeners are bound while both file access and computer use are off
//! (or when file access has no granted folders and computer use is off).
//! Every request must use a localhost `Host` header (anti DNS-rebinding),
//! `POST /mcp`, and a per-session 256-bit CSPRNG bearer token checked in
//! constant time.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::{json, Value};
use tauri::{AppHandle, Manager};

use crate::config::{ComputerUseLevel, Config, FileAccessLevel};
use crate::state::AppCore;
use crate::{computer_use, file_bridge, hotkeys};

const MAX_HTTP_BYTES: usize = 262_144;
const MCP_PROTOCOL_VERSION: &str = "2025-03-26";

struct ServerState {
    port: u16,
    token: String,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

static SERVER: Mutex<Option<ServerState>> = Mutex::new(None);

/// Pure check: the TCP listener binds ONLY when a user-enabled bridge needs it.
pub fn should_listen(config: &Config) -> bool {
    let files_active = config.file_access.level != FileAccessLevel::Off
        && !config.file_access.allowed_folders.is_empty();
    let computer_active = config.computer_use.level != ComputerUseLevel::Off;
    files_active || computer_active
}

/// Returns `(running, session_token)` for Rusty Options status display.
pub fn status() -> (bool, Option<String>) {
    match SERVER.lock() {
        Ok(guard) => match guard.as_ref() {
            Some(state) => (true, Some(state.token.clone())),
            None => (false, None),
        },
        Err(_) => (false, None),
    }
}

/// Constant-time slice comparison to avoid bearer token timing side channels.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Defeats DNS rebinding by accepting only loopback `Host` headers matching the
/// bound port.
pub fn is_valid_host_header(host: &str, port: u16) -> bool {
    let lower = host.trim().to_ascii_lowercase();
    lower == format!("127.0.0.1:{port}")
        || lower == format!("localhost:{port}")
        || lower == format!("[::1]:{port}")
}

fn generate_token() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    #[cfg(windows)]
    {
        #[link(name = "advapi32")]
        extern "system" {
            fn SystemFunction036(random_buffer: *mut u8, random_buffer_length: u32) -> u8;
        }
        let ok = unsafe { SystemFunction036(bytes.as_mut_ptr(), bytes.len() as u32) };
        if ok == 0 {
            return Err("OS CSPRNG failed".to_string());
        }
    }
    #[cfg(target_os = "linux")]
    {
        let mut file =
            std::fs::File::open("/dev/urandom").map_err(|e| format!("urandom failed: {e}"))?;
        file.read_exact(&mut bytes)
            .map_err(|e| format!("urandom read failed: {e}"))?;
    }
    let mut hex = String::with_capacity(64);
    for byte in bytes {
        hex.push_str(&format!("{byte:02x}"));
    }
    Ok(hex)
}

/// Stops the localhost MCP server immediately and drops the session token.
pub fn stop() {
    let taken = {
        let Ok(mut guard) = SERVER.lock() else {
            return;
        };
        guard.take()
    };
    if let Some(mut state) = taken {
        state.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = state.handle.take() {
            let _ = handle.join();
        }
        log::info!("local MCP server stopped");
    }
}

/// Reconciles the running TCP listener with the current config.
pub fn reconcile(app: &AppHandle) {
    let config = app.state::<AppCore>().config_snapshot();
    if !should_listen(&config) {
        stop();
        hotkeys::sync_kill_switch_hotkey(app, false);
        return;
    }
    let target_port = config.mcp_port;
    let already_ok = SERVER
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|s| s.port == target_port))
        .unwrap_or(false);
    if already_ok {
        hotkeys::sync_kill_switch_hotkey(app, true);
        return;
    }
    stop();
    let token = match generate_token() {
        Ok(token) => token,
        Err(error) => {
            log::warn!("cannot start local MCP server: {error}");
            hotkeys::sync_kill_switch_hotkey(app, false);
            return;
        }
    };
    let addr = format!("127.0.0.1:{target_port}");
    let listener = match TcpListener::bind(&addr) {
        Ok(listener) => listener,
        Err(error) => {
            log::warn!("cannot bind local MCP server at {addr}: {error}");
            hotkeys::sync_kill_switch_hotkey(app, false);
            return;
        }
    };
    if let Err(error) = listener.set_nonblocking(true) {
        log::warn!("cannot set nonblocking on MCP listener: {error}");
        hotkeys::sync_kill_switch_hotkey(app, false);
        return;
    }
    let stop_flag = Arc::new(AtomicBool::new(false));
    let thread_stop = stop_flag.clone();
    let thread_token = token.clone();
    let thread_app = app.clone();
    let spawned = thread::Builder::new()
        .name("muse-mcp".to_string())
        .spawn(move || {
            log::info!("local MCP server listening on {addr}");
            while !thread_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _peer)) => {
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                        handle_connection(stream, &thread_app, target_port, &thread_token);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(100));
                    }
                    Err(err) => {
                        log::warn!("MCP accept error: {err}");
                        thread::sleep(Duration::from_millis(200));
                    }
                }
            }
        });
    match spawned {
        Ok(handle) => {
            if let Ok(mut guard) = SERVER.lock() {
                *guard = Some(ServerState {
                    port: target_port,
                    token,
                    stop: stop_flag,
                    handle: Some(handle),
                });
            }
            hotkeys::sync_kill_switch_hotkey(app, true);
        }
        Err(error) => {
            log::warn!("could not spawn MCP server thread: {error}");
            hotkeys::sync_kill_switch_hotkey(app, false);
        }
    }
}

fn write_http(mut stream: TcpStream, status: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

fn handle_connection(mut stream: TcpStream, app: &AppHandle, port: u16, expected_token: &str) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end;
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => return,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > MAX_HTTP_BYTES {
                    write_http(stream, "413 Payload Too Large", r#"{"error":"too_large"}"#);
                    return;
                }
                if let Some(pos) = find_header_end(&buf) {
                    header_end = pos;
                    break;
                }
            }
            Err(_) => return,
        }
    }

    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.lines();
    let Some(request_line) = lines.next() else {
        write_http(stream, "400 Bad Request", r#"{"error":"bad_request"}"#);
        return;
    };
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");
    if method != "POST" || path != "/mcp" {
        write_http(stream, "404 Not Found", r#"{"error":"not_found"}"#);
        return;
    }

    let mut host_header: Option<String> = None;
    let mut auth_header: Option<String> = None;
    let mut content_length: usize = 0;
    let mut origin_present = false;
    for line in lines {
        if let Some((key, value)) = line.split_once(':') {
            let key_lower = key.trim().to_ascii_lowercase();
            let val = value.trim();
            match key_lower.as_str() {
                "host" => host_header = Some(val.to_string()),
                "authorization" => auth_header = Some(val.to_string()),
                "origin" => origin_present = true,
                "content-length" => {
                    content_length = val.parse::<usize>().unwrap_or(usize::MAX);
                }
                _ => {}
            }
        }
    }

    if origin_present {
        write_http(stream, "403 Forbidden", r#"{"error":"origin_rejected"}"#);
        return;
    }
    if !host_header
        .as_deref()
        .is_some_and(|h| is_valid_host_header(h, port))
    {
        write_http(stream, "403 Forbidden", r#"{"error":"invalid_host"}"#);
        return;
    }
    let presented = auth_header
        .as_deref()
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or("");
    if !constant_time_eq(presented.as_bytes(), expected_token.as_bytes()) {
        write_http(stream, "401 Unauthorized", r#"{"error":"unauthorized"}"#);
        return;
    }
    if content_length > MAX_HTTP_BYTES {
        write_http(stream, "413 Payload Too Large", r#"{"error":"too_large"}"#);
        return;
    }

    let body_start = header_end + 4;
    while buf.len().saturating_sub(body_start) < content_length {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > MAX_HTTP_BYTES {
                    write_http(stream, "413 Payload Too Large", r#"{"error":"too_large"}"#);
                    return;
                }
            }
            Err(_) => return,
        }
    }
    let body_end = (body_start + content_length).min(buf.len());
    let Ok(payload) = serde_json::from_slice::<Value>(&buf[body_start..body_end]) else {
        write_http(
            stream,
            "400 Bad Request",
            r#"{"jsonrpc":"2.0","error":{"code":-32700,"message":"parse error"},"id":null}"#,
        );
        return;
    };

    let config = app.state::<AppCore>().config_snapshot();
    match handle_jsonrpc(&payload, &config) {
        Some(response) => write_http(stream, "200 OK", &response.to_string()),
        None => write_http(stream, "202 Accepted", ""),
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

/// Pure JSON-RPC 2.0 MCP router (supports `initialize`, `ping`, `tools/list`,
/// `tools/call`). Notifications without an `id` return `None`.
pub fn handle_jsonrpc(request: &Value, config: &Config) -> Option<Value> {
    let id = request.get("id").cloned();
    let method = request.get("method").and_then(Value::as_str).unwrap_or("");
    let params = request.get("params").cloned().unwrap_or_else(|| json!({}));

    match method {
        "notifications/initialized" => None,
        "initialize" => id.map(|id| {
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": MCP_PROTOCOL_VERSION,
                    "capabilities": { "tools": {} },
                    "serverInfo": {
                        "name": "rusty-muse-local-mcp",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }
            })
        }),
        "ping" => id.map(|id| json!({ "jsonrpc": "2.0", "id": id, "result": {} })),
        "tools/list" => {
            let mut tools = file_bridge::tool_definitions(config.file_access.level);
            tools.extend(computer_use::tool_definitions(config.computer_use.level));
            id.map(|id| json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": tools } }))
        }
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if file_bridge::handles_tool(name) {
                let outcome = file_bridge::call_tool(name, &args, &config.file_access);
                id.map(|id| match outcome {
                    Ok(value) => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "content": [{ "type": "text", "text": value.to_string() }],
                            "isError": false
                        }
                    }),
                    Err(error) => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "content": [{ "type": "text", "text": error }],
                            "isError": true
                        }
                    }),
                })
            } else if computer_use::handles_tool(name) {
                let outcome = computer_use::call_tool(name, &args, &config.computer_use);
                id.map(|id| match outcome {
                    Ok(computer_use::ToolOutput::Text(text)) => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "isError": false
                        }
                    }),
                    Ok(computer_use::ToolOutput::ImagePngBase64(data)) => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "content": [{
                                "type": "image",
                                "data": data,
                                "mimeType": "image/png"
                            }],
                            "isError": false
                        }
                    }),
                    Err(error) => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "content": [{ "type": "text", "text": error }],
                            "isError": true
                        }
                    }),
                })
            } else {
                id.map(|id| {
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "content": [{
                                "type": "text",
                                "text": format!("unknown tool: {name}")
                            }],
                            "isError": true
                        }
                    })
                })
            }
        }
        _ => id.map(|id| {
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": format!("method not found: {method}") }
            })
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_never_starts_listener() {
        let mut config = Config::default();
        assert!(!should_listen(&config));
        config.file_access.level = FileAccessLevel::ReadOnly;
        assert!(!should_listen(&config), "no folders granted yet");
        config.file_access.allowed_folders.push("/tmp/x".into());
        assert!(should_listen(&config));
    }

    #[test]
    fn host_header_and_constant_time_auth_work() {
        assert!(is_valid_host_header("127.0.0.1:38451", 38451));
        assert!(is_valid_host_header("localhost:38451", 38451));
        assert!(is_valid_host_header("[::1]:38451", 38451));
        assert!(!is_valid_host_header("evil.example:38451", 38451));
        assert!(!is_valid_host_header("127.0.0.1:9999", 38451));
        assert!(constant_time_eq(b"abc123", b"abc123"));
        assert!(!constant_time_eq(b"abc123", b"abc124"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
    }

    #[test]
    fn jsonrpc_handles_initialize_and_empty_tools_when_off() {
        let config = Config::default();
        let init = handle_jsonrpc(
            &json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
            &config,
        )
        .expect("init reply");
        assert_eq!(init["result"]["protocolVersion"], MCP_PROTOCOL_VERSION);

        let list = handle_jsonrpc(
            &json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}),
            &config,
        )
        .expect("list reply");
        assert_eq!(list["result"]["tools"], json!([]));

        let notif = handle_jsonrpc(
            &json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            &config,
        );
        assert!(notif.is_none());
    }
}
