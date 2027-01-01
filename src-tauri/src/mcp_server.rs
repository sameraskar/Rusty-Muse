//! Localhost-only Streamable HTTP MCP server (`127.0.0.1:<port>/mcp`).
//!
//! Zero listeners are bound while both file access and computer use are off
//! (or when file access has no granted folders and computer use is off).
//!
//! Security model:
//! - Binds `127.0.0.1` only.
//! - Rejects any request carrying an `Origin` header (`403 Forbidden`).
//! - Validates a per-session 256-bit CSPRNG bearer token in constant time.
//! - Accepts loopback `Host` headers directly, and accepts non-loopback
//!   (tunnel) `Host` headers ONLY when the bearer token is valid.
//! - Never logs bearer tokens or request bodies; logs structured HTTP
//!   rejection reasons instead of closing sockets silently.
//! - Sets accepted sockets back to blocking mode before reading (fixing the
//!   Windows `ws2_32` bug where accepted streams inherit non-blocking mode
//!   from the listener and fail their first read with `WouldBlock`).

use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tauri::{AppHandle, Manager};

use crate::config::{ComputerUseLevel, Config, FileAccessLevel};
use crate::state::AppCore;
use crate::{computer_use, file_bridge, hotkeys};

const MAX_HTTP_BYTES: usize = 10 * 1024 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_KEEPALIVE_REQUESTS: usize = 64;
const MAX_CONCURRENT_CONNS: usize = 16;
const IO_TIMEOUT: Duration = Duration::from_secs(15);
const STOP_POLL: Duration = Duration::from_millis(200);
pub const MCP_PROTOCOL_VERSION: &str = "2025-03-26";
const ALLOW_METHODS_ALL: &str = "POST, GET, HEAD, OPTIONS";
const ALLOW_METHODS_NO_GET: &str = "POST, HEAD, OPTIONS";

struct ServerState {
    port: u16,
    token: String,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

static SERVER: Mutex<Option<ServerState>> = Mutex::new(None);
static ACTIVE_CONNS: AtomicUsize = AtomicUsize::new(0);

struct ConnGuard;

impl ConnGuard {
    fn try_acquire() -> Option<Self> {
        loop {
            let current = ACTIVE_CONNS.load(Ordering::Relaxed);
            if current >= MAX_CONCURRENT_CONNS {
                return None;
            }
            if ACTIVE_CONNS
                .compare_exchange_weak(current, current + 1, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
            {
                return Some(Self);
            }
        }
    }
}

impl Drop for ConnGuard {
    fn drop(&mut self) {
        ACTIVE_CONNS.fetch_sub(1, Ordering::AcqRel);
    }
}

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

/// Defeats DNS rebinding by recognizing loopback `Host` headers matching the
/// bound port.
pub fn is_valid_host_header(host: &str, port: u16) -> bool {
    let lower = host.trim().to_ascii_lowercase();
    lower == format!("127.0.0.1:{port}")
        || lower == format!("localhost:{port}")
        || lower == format!("[::1]:{port}")
}

fn fill_random_bytes(bytes: &mut [u8]) -> Result<(), String> {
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
        file.read_exact(bytes)
            .map_err(|e| format!("urandom read failed: {e}"))?;
    }
    Ok(())
}

/// Generates a hex-encoded random string using the OS CSPRNG (used for bearer
/// tokens, session IDs, and separate Trusted chat capability tokens).
pub fn random_hex(num_bytes: usize) -> Result<String, String> {
    let mut bytes = vec![0u8; num_bytes];
    fill_random_bytes(&mut bytes)?;
    let mut hex = String::with_capacity(num_bytes * 2);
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

/// Replaces the persisted bearer token, then restarts the server with it.
/// `reconcile` restarts an enabled tunnel too. The token is never audited.
pub fn rotate_token(app: &AppHandle) -> Result<(), String> {
    let dir = app
        .state::<AppCore>()
        .paths
        .config_file
        .parent()
        .map(std::path::Path::to_path_buf)
        .ok_or_else(|| "no config folder for the bearer token".to_string())?;
    crate::secret_store::rotate_bearer(&dir)?;
    crate::tunnel::stop();
    stop();
    reconcile(app);
    crate::audit::record(
        "bridge",
        "rotate_token",
        "allowed",
        "bearer",
        "rotated in Rusty Options",
    );
    Ok(())
}

/// Reconciles the running TCP listener with the current config.
pub fn reconcile(app: &AppHandle) {
    let config = app.state::<AppCore>().config_snapshot();
    if !should_listen(&config) {
        crate::tunnel::stop();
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
        crate::tunnel::start_if_ready(app);
        return;
    }
    crate::tunnel::stop();
    stop();
    let config_dir = app
        .state::<AppCore>()
        .paths
        .config_file
        .parent()
        .map(std::path::Path::to_path_buf);
    let bearer = match config_dir {
        Some(dir) => crate::secret_store::load_or_create_bearer(&dir),
        None => {
            log::warn!("no config folder, MCP bearer token is per session");
            random_hex(32)
        }
    };
    let token = match bearer {
        Ok(token) => token,
        Err(error) => {
            log::warn!("cannot start local MCP server: {error}");
            hotkeys::sync_kill_switch_hotkey(app, false);
            return;
        }
    };
    let session_id = match random_hex(16) {
        Ok(id) => id,
        Err(error) => {
            log::warn!("cannot generate MCP session id: {error}");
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
    let thread_session = session_id;
    let thread_app = app.clone();
    let spawned = thread::Builder::new()
        .name("muse-mcp".to_string())
        .spawn(move || {
            log::info!("local MCP server listening on {addr}");
            while !thread_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _peer)) => {
                        // On Windows (ws2_32), accepted sockets inherit non-blocking mode
                        // from a non-blocking listener, and set_read_timeout does not clear it.
                        if let Err(error) = stream.set_nonblocking(false) {
                            log::warn!("MCP could not switch socket to blocking mode: {error}");
                        }
                        let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
                        let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
                        let Some(guard) = ConnGuard::try_acquire() else {
                            log::warn!(
                                "MCP rejected connection status=503 reason=max_concurrent_connections"
                            );
                            write_response(
                                &mut (&stream),
                                "503 Service Unavailable",
                                Some("application/json"),
                                r#"{"error":"busy","detail":"too many concurrent connections"}"#,
                                &[],
                                false,
                            );
                            continue;
                        };
                        let worker_app = thread_app.clone();
                        let worker_token = thread_token.clone();
                        let worker_session = thread_session.clone();
                        let worker_stop = thread_stop.clone();
                        let spawned_worker = thread::Builder::new()
                            .name("muse-mcp-req".to_string())
                            .spawn(move || {
                                let _guard = guard;
                                serve_connection(
                                    stream,
                                    move || worker_app.state::<AppCore>().config_snapshot(),
                                    target_port,
                                    &worker_token,
                                    &worker_session,
                                    &worker_stop,
                                );
                            });
                        if let Err(error) = spawned_worker {
                            log::warn!("could not spawn MCP request thread: {error}");
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(50));
                    }
                    Err(err) => {
                        log::warn!("MCP accept error: {err}");
                        thread::sleep(Duration::from_millis(150));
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
            crate::tunnel::start_if_ready(app);
        }
        Err(error) => {
            log::warn!("could not spawn MCP server thread: {error}");
            hotkeys::sync_kill_switch_hotkey(app, false);
        }
    }
}

fn write_response(
    writer: &mut impl Write,
    status: &str,
    content_type: Option<&str>,
    body: &str,
    extra_headers: &[(&str, &str)],
    keep_alive: bool,
) -> bool {
    let mut head = format!("HTTP/1.1 {status}\r\n");
    if let Some(ct) = content_type {
        head.push_str(&format!("Content-Type: {ct}\r\n"));
    }
    head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    head.push_str("Cache-Control: no-store\r\n");
    for (name, value) in extra_headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if keep_alive {
        head.push_str("Connection: keep-alive\r\n\r\n");
    } else {
        head.push_str("Connection: close\r\n\r\n");
    }
    if writer.write_all(head.as_bytes()).is_err() {
        return false;
    }
    if !body.is_empty() && writer.write_all(body.as_bytes()).is_err() {
        return false;
    }
    writer.flush().is_ok()
}

fn write_rejection(
    writer: &mut impl Write,
    meta: &ReqMeta,
    status: &str,
    reason: &str,
    body: &str,
    extra_headers: &[(&str, &str)],
) {
    log::warn!(
        "MCP rejected method={} path={} status={} reason={} chunked={} has_origin={}",
        meta.method,
        meta.path,
        status,
        reason,
        meta.chunked,
        meta.origin_present
    );
    write_response(
        writer,
        status,
        Some("application/json"),
        body,
        extra_headers,
        false,
    );
}

#[derive(Debug, Default)]
struct ReqMeta {
    method: String,
    path: String,
    version: String,
    host: Option<String>,
    authorization: Option<String>,
    content_length: Option<usize>,
    content_length_invalid: bool,
    /// A second Content-Length header disagreed with the first.
    content_length_conflict: bool,
    /// Any Transfer-Encoding header was sent, chunked or not.
    transfer_encoding_present: bool,
    chunked: bool,
    expect_continue: bool,
    origin_present: bool,
    connection_close: bool,
}

fn parse_request_head(raw: &str) -> Result<ReqMeta, &'static str> {
    let mut lines = raw.split("\r\n");
    let request_line = lines.next().ok_or("missing_request_line")?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next().ok_or("missing_method")?;
    let target = parts.next().ok_or("missing_target")?;
    let version = parts.next().ok_or("missing_http_version")?;
    if !version.starts_with("HTTP/1.") {
        return Err("unsupported_http_version");
    }
    let path = target.split('?').next().unwrap_or(target);
    let mut meta = ReqMeta {
        method: method.to_string(),
        path: path.to_string(),
        version: version.to_string(),
        connection_close: version == "HTTP/1.0",
        ..ReqMeta::default()
    };

    for line in lines {
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            return Err("malformed_header_line");
        };
        let key_lower = key.trim().to_ascii_lowercase();
        let val = value.trim();
        match key_lower.as_str() {
            "host" => meta.host = Some(val.to_string()),
            "authorization" => meta.authorization = Some(val.to_string()),
            "origin" => meta.origin_present = true,
            "content-length" => match val.parse::<usize>() {
                Ok(n) => {
                    if meta.content_length.is_some_and(|prev| prev != n) {
                        meta.content_length_conflict = true;
                    }
                    meta.content_length = Some(n);
                }
                Err(_) => meta.content_length_invalid = true,
            },
            "transfer-encoding" => {
                meta.transfer_encoding_present = true;
                if val
                    .split(',')
                    .any(|part| part.trim().eq_ignore_ascii_case("chunked"))
                {
                    meta.chunked = true;
                }
            }
            "expect" => {
                if val.eq_ignore_ascii_case("100-continue") {
                    meta.expect_continue = true;
                }
            }
            "connection" => {
                if val
                    .split(',')
                    .any(|part| part.trim().eq_ignore_ascii_case("close"))
                {
                    meta.connection_close = true;
                } else if val
                    .split(',')
                    .any(|part| part.trim().eq_ignore_ascii_case("keep-alive"))
                {
                    meta.connection_close = false;
                }
            }
            _ => {}
        }
    }
    Ok(meta)
}

fn extract_bearer_token(header: Option<&str>) -> Option<&str> {
    let raw = header?.trim();
    // `get` returns None when byte 7 is inside a character, so a non-ASCII
    // header is refused instead of panicking the connection thread.
    let scheme = raw.get(..7)?;
    if scheme.eq_ignore_ascii_case("bearer ") {
        raw.get(7..).map(str::trim)
    } else {
        None
    }
}

fn read_more(reader: &mut impl Read, buf: &mut Vec<u8>, max_len: usize) -> io::Result<usize> {
    let mut chunk = [0u8; 4096];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => return Ok(0),
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > max_len {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "payload_too_large",
                    ));
                }
                return Ok(n);
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

/// Decodes an HTTP/1.1 `Transfer-Encoding: chunked` body from `buf` (reading
/// additional bytes from `reader` as needed). Leaves any bytes belonging to
/// the next pipelined/keep-alive request in `buf`.
pub fn decode_chunked_body(
    reader: &mut impl Read,
    buf: &mut Vec<u8>,
    max_body_bytes: usize,
) -> Result<Vec<u8>, &'static str> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    loop {
        let line_end = loop {
            if let Some(rel) = buf[pos..].windows(2).position(|w| w == b"\r\n") {
                break pos + rel;
            }
            if buf.len() - pos > 1024 {
                return Err("chunk_size_line_too_long");
            }
            match read_more(reader, buf, max_body_bytes + MAX_HEADER_BYTES) {
                Ok(0) => return Err("unexpected_eof_in_chunk_size"),
                Ok(_) => {}
                Err(err) if err.kind() == io::ErrorKind::InvalidData => {
                    return Err("payload_too_large");
                }
                Err(_) => return Err("read_error_in_chunk_size"),
            }
        };
        let size_line = String::from_utf8_lossy(&buf[pos..line_end]);
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let chunk_size = usize::from_str_radix(size_hex, 16).map_err(|_| "invalid_chunk_size")?;
        pos = line_end + 2;

        if chunk_size == 0 {
            // Consume optional trailer headers ending in an empty CRLF line.
            loop {
                let trailer_end = loop {
                    if let Some(rel) = buf[pos..].windows(2).position(|w| w == b"\r\n") {
                        break pos + rel;
                    }
                    match read_more(reader, buf, max_body_bytes + MAX_HEADER_BYTES) {
                        Ok(0) => {
                            buf.clear();
                            return Ok(out);
                        }
                        Ok(_) => {}
                        Err(_) => return Err("read_error_in_chunk_trailer"),
                    }
                };
                let is_empty = trailer_end == pos;
                pos = trailer_end + 2;
                if is_empty {
                    buf.drain(..pos);
                    return Ok(out);
                }
            }
        }

        if out.len().saturating_add(chunk_size) > max_body_bytes {
            return Err("payload_too_large");
        }
        let needed = pos.saturating_add(chunk_size).saturating_add(2);
        while buf.len() < needed {
            match read_more(reader, buf, needed.max(max_body_bytes + MAX_HEADER_BYTES)) {
                Ok(0) => return Err("unexpected_eof_in_chunk_data"),
                Ok(_) => {}
                Err(err) if err.kind() == io::ErrorKind::InvalidData => {
                    return Err("payload_too_large");
                }
                Err(_) => return Err("read_error_in_chunk_data"),
            }
        }
        out.extend_from_slice(&buf[pos..pos + chunk_size]);
        if &buf[pos + chunk_size..pos + chunk_size + 2] != b"\r\n" {
            return Err("missing_chunk_crlf");
        }
        pos += chunk_size + 2;
    }
}

fn read_fixed_body(
    reader: &mut impl Read,
    buf: &mut Vec<u8>,
    content_length: usize,
) -> Result<Vec<u8>, &'static str> {
    if content_length > MAX_HTTP_BYTES {
        return Err("payload_too_large");
    }
    while buf.len() < content_length {
        match read_more(reader, buf, MAX_HTTP_BYTES) {
            Ok(0) => return Err("unexpected_eof_in_body"),
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::InvalidData => {
                return Err("payload_too_large");
            }
            Err(_) => return Err("read_error_in_body"),
        }
    }
    let body = buf[..content_length].to_vec();
    buf.drain(..content_length);
    Ok(body)
}

fn is_retryable_read_err(kind: io::ErrorKind) -> bool {
    matches!(
        kind,
        io::ErrorKind::Interrupted | io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    )
}

/// Wraps a `TcpStream` with an overall request deadline and periodic `stop_flag`
/// checks so slow trickling readers cannot hold slots indefinitely or outlive stop.
struct BoundedStream<'a> {
    stream: &'a mut TcpStream,
    stop_flag: &'a AtomicBool,
    deadline: Instant,
}

impl Read for BoundedStream<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.stop_flag.load(Ordering::SeqCst) {
                return Err(io::Error::new(
                    io::ErrorKind::ConnectionAborted,
                    "server_stopped",
                ));
            }
            let Some(rem) = self.deadline.checked_duration_since(Instant::now()) else {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "request_deadline"));
            };
            if rem.is_zero() {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "request_deadline"));
            }
            let _ = self.stream.set_read_timeout(Some(rem.min(STOP_POLL)));
            match self.stream.read(buf) {
                Ok(n) => return Ok(n),
                Err(err) if is_retryable_read_err(err.kind()) => continue,
                Err(err) => return Err(err),
            }
        }
    }
}

/// Serves one TCP connection (with HTTP/1.1 keep-alive support).
/// Separated from `AppHandle` so real TCP integration tests can cover it.
pub fn serve_connection(
    stream: TcpStream,
    config_provider: impl Fn() -> Config,
    port: u16,
    expected_token: &str,
    session_id: &str,
    stop_flag: &AtomicBool,
) {
    serve_connection_with_timeout(
        stream,
        config_provider,
        port,
        expected_token,
        session_id,
        stop_flag,
        IO_TIMEOUT,
    );
}

/// Serves one TCP connection with a configurable total request-header deadline.
pub(crate) fn serve_connection_with_timeout(
    mut stream: TcpStream,
    config_provider: impl Fn() -> Config,
    port: u16,
    expected_token: &str,
    session_id: &str,
    stop_flag: &AtomicBool,
    header_timeout: Duration,
) {
    let mut buf = Vec::new();
    for _ in 0..MAX_KEEPALIVE_REQUESTS {
        if stop_flag.load(Ordering::SeqCst) {
            return;
        }
        let header_deadline = Instant::now() + header_timeout;
        let header_end = loop {
            if stop_flag.load(Ordering::SeqCst) {
                return;
            }
            if let Some(pos) = find_header_end(&buf) {
                break pos;
            }
            if buf.len() > MAX_HEADER_BYTES {
                log::warn!("MCP rejected status=431 reason=headers_too_large");
                write_response(
                    &mut stream,
                    "431 Request Header Fields Too Large",
                    Some("application/json"),
                    r#"{"error":"headers_too_large"}"#,
                    &[],
                    false,
                );
                return;
            }
            let read_res = {
                let mut bounded = BoundedStream {
                    stream: &mut stream,
                    stop_flag,
                    deadline: header_deadline,
                };
                read_more(&mut bounded, &mut buf, MAX_HEADER_BYTES)
            };
            match read_res {
                Ok(0) => {
                    if !buf.is_empty() {
                        log::warn!(
                            "MCP closed with incomplete request headers ({} bytes)",
                            buf.len()
                        );
                    }
                    return;
                }
                Ok(_) => {}
                Err(err) if err.kind() == io::ErrorKind::InvalidData => {
                    log::warn!("MCP rejected status=431 reason=headers_too_large");
                    write_response(
                        &mut stream,
                        "431 Request Header Fields Too Large",
                        Some("application/json"),
                        r#"{"error":"headers_too_large"}"#,
                        &[],
                        false,
                    );
                    return;
                }
                Err(err)
                    if matches!(
                        err.kind(),
                        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                    ) =>
                {
                    if !buf.is_empty() {
                        log::warn!("MCP rejected status=408 reason=header_read_timeout");
                        write_response(
                            &mut stream,
                            "408 Request Timeout",
                            Some("application/json"),
                            r#"{"error":"request_timeout"}"#,
                            &[],
                            false,
                        );
                    }
                    return;
                }
                Err(_) => return,
            }
        };

        let raw_head = match std::str::from_utf8(&buf[..header_end]) {
            Ok(s) => s.to_string(),
            Err(_) => {
                log::warn!("MCP rejected status=400 reason=non_utf8_headers");
                write_response(
                    &mut stream,
                    "400 Bad Request",
                    Some("application/json"),
                    r#"{"error":"bad_request","detail":"headers must be UTF-8"}"#,
                    &[],
                    false,
                );
                return;
            }
        };
        buf.drain(..header_end + 4);

        let meta = match parse_request_head(&raw_head) {
            Ok(m) => m,
            Err(reason) => {
                log::warn!("MCP rejected status=400 reason={reason}");
                write_response(
                    &mut stream,
                    "400 Bad Request",
                    Some("application/json"),
                    &format!(r#"{{"error":"bad_request","reason":"{reason}"}}"#),
                    &[],
                    false,
                );
                return;
            }
        };

        let keep_alive = !meta.connection_close && meta.version == "HTTP/1.1";

        if meta.path != "/mcp" {
            write_rejection(
                &mut stream,
                &meta,
                "404 Not Found",
                "unknown_path",
                r#"{"error":"not_found","detail":"use /mcp"}"#,
                &[],
            );
            return;
        }

        if meta.origin_present {
            write_rejection(
                &mut stream,
                &meta,
                "403 Forbidden",
                "origin_rejected",
                r#"{"error":"origin_rejected"}"#,
                &[],
            );
            return;
        }

        let host_ok = meta
            .host
            .as_deref()
            .is_some_and(|h| is_valid_host_header(h, port));
        let config_now = config_provider();
        let auth_result = authenticate_token(
            extract_bearer_token(meta.authorization.as_deref()),
            expected_token,
            &config_now,
            crate::config::now_epoch_secs(),
        );
        let auth_ctx = auth_result.as_ref().ok().cloned();
        let token_ok = auth_ctx.is_some();

        if !host_ok && !token_ok {
            write_rejection(
                &mut stream,
                &meta,
                "403 Forbidden",
                "invalid_host",
                r#"{"error":"invalid_host"}"#,
                &[],
            );
            return;
        }
        let unauth_reason = auth_result.err().unwrap_or("unauthorized");

        let session_header = [("Mcp-Session-Id", session_id)];
        match meta.method.as_str() {
            "OPTIONS" => {
                if !write_response(
                    &mut stream,
                    "204 No Content",
                    None,
                    "",
                    &[("Allow", ALLOW_METHODS_ALL)],
                    keep_alive,
                ) || !keep_alive
                {
                    return;
                }
                continue;
            }
            "HEAD" => {
                if !token_ok {
                    write_rejection(
                        &mut stream,
                        &meta,
                        "401 Unauthorized",
                        unauth_reason,
                        &format!(r#"{{"error":"{unauth_reason}"}}"#),
                        &[],
                    );
                    return;
                }
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 0\r\nCache-Control: no-store\r\nAllow: {ALLOW_METHODS_ALL}\r\nMcp-Session-Id: {session_id}\r\nConnection: {}\r\n\r\n",
                    if keep_alive { "keep-alive" } else { "close" }
                );
                if stream.write_all(head.as_bytes()).is_err()
                    || stream.flush().is_err()
                    || !keep_alive
                {
                    return;
                }
                continue;
            }
            "GET" => {
                if !token_ok {
                    write_rejection(
                        &mut stream,
                        &meta,
                        "401 Unauthorized",
                        unauth_reason,
                        &format!(r#"{{"error":"{unauth_reason}"}}"#),
                        &[],
                    );
                    return;
                }
                write_response(
                    &mut stream,
                    "405 Method Not Allowed",
                    Some("application/json"),
                    r#"{"error":"method_not_allowed","detail":"GET SSE stream is not supported; use POST /mcp"}"#,
                    &[
                        ("Allow", ALLOW_METHODS_NO_GET),
                        ("Mcp-Session-Id", session_id),
                    ],
                    keep_alive,
                );
                if !keep_alive {
                    return;
                }
                continue;
            }
            "POST" => {
                if !token_ok {
                    write_rejection(
                        &mut stream,
                        &meta,
                        "401 Unauthorized",
                        unauth_reason,
                        &format!(r#"{{"error":"{unauth_reason}"}}"#),
                        &[],
                    );
                    return;
                }
            }
            _ => {
                write_rejection(
                    &mut stream,
                    &meta,
                    "405 Method Not Allowed",
                    "method_not_allowed",
                    r#"{"error":"method_not_allowed","detail":"use POST /mcp"}"#,
                    &[("Allow", ALLOW_METHODS_ALL)],
                );
                return;
            }
        }

        if meta.content_length_invalid {
            write_rejection(
                &mut stream,
                &meta,
                "400 Bad Request",
                "invalid_content_length",
                r#"{"error":"invalid_content_length"}"#,
                &[],
            );
            return;
        }
        // Two framings for one body is a request smuggling vector: refuse it
        // and close instead of guessing which length the sender meant.
        if (meta.transfer_encoding_present && meta.content_length.is_some())
            || meta.content_length_conflict
        {
            write_rejection(
                &mut stream,
                &meta,
                "400 Bad Request",
                "ambiguous_framing",
                r#"{"error":"ambiguous_framing"}"#,
                &[],
            );
            return;
        }
        if meta.content_length.is_some_and(|len| len > MAX_HTTP_BYTES) {
            write_rejection(
                &mut stream,
                &meta,
                "413 Payload Too Large",
                "payload_too_large",
                r#"{"error":"too_large"}"#,
                &[],
            );
            return;
        }
        if meta.expect_continue
            && (stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").is_err()
                || stream.flush().is_err())
        {
            return;
        }

        let body_deadline = Instant::now() + IO_TIMEOUT;
        let body_result = {
            let mut bounded = BoundedStream {
                stream: &mut stream,
                stop_flag,
                deadline: body_deadline,
            };
            if meta.chunked {
                decode_chunked_body(&mut bounded, &mut buf, MAX_HTTP_BYTES)
            } else if let Some(len) = meta.content_length {
                read_fixed_body(&mut bounded, &mut buf, len)
            } else {
                Ok(Vec::new())
            }
        };

        let body = match body_result {
            Ok(bytes) => bytes,
            Err("payload_too_large") => {
                write_rejection(
                    &mut stream,
                    &meta,
                    "413 Payload Too Large",
                    "payload_too_large",
                    r#"{"error":"too_large"}"#,
                    &[],
                );
                return;
            }
            Err(reason) => {
                write_rejection(
                    &mut stream,
                    &meta,
                    "400 Bad Request",
                    reason,
                    &format!(r#"{{"error":"bad_request","reason":"{reason}"}}"#),
                    &[],
                );
                return;
            }
        };

        let payload = match serde_json::from_slice::<Value>(&body) {
            Ok(val) => val,
            Err(_) => {
                write_rejection(
                    &mut stream,
                    &meta,
                    "400 Bad Request",
                    "invalid_json",
                    r#"{"jsonrpc":"2.0","error":{"code":-32700,"message":"parse error"},"id":null}"#,
                    &session_header,
                );
                return;
            }
        };
        if payload.is_array() {
            write_rejection(
                &mut stream,
                &meta,
                "400 Bad Request",
                "batch_not_supported",
                r#"{"jsonrpc":"2.0","error":{"code":-32600,"message":"batch requests are not supported"},"id":null}"#,
                &session_header,
            );
            return;
        }

        let active_auth = auth_ctx.unwrap_or_default();
        let ok = match handle_jsonrpc_with_live_config(&payload, &config_provider, &active_auth) {
            Some(response) => write_response(
                &mut stream,
                "200 OK",
                Some("application/json"),
                &response.to_string(),
                &session_header,
                keep_alive,
            ),
            None => write_response(
                &mut stream,
                "202 Accepted",
                None,
                "",
                &session_header,
                keep_alive,
            ),
        };
        if !ok || !keep_alive {
            return;
        }
    }
}

/// Validates either the main MCP bearer token OR a separate named Trusted
/// chat capability token (enforcing session expiry and kill-switch cooldown).
pub fn authenticate_token(
    presented: Option<&str>,
    expected_token: &str,
    config: &Config,
    now: u64,
) -> Result<computer_use::AuthContext, &'static str> {
    let Some(token) = presented.filter(|value| !value.trim().is_empty()) else {
        return Err("unauthorized");
    };
    if !expected_token.trim().is_empty()
        && constant_time_eq(token.as_bytes(), expected_token.as_bytes())
    {
        let trusted_active = computer_use::is_general_trust_active(&config.computer_use, now);
        return Ok(computer_use::AuthContext {
            trusted_active,
            chat_label: None,
        });
    }
    for session in &config.computer_use.trusted_chats {
        if session.token.trim().is_empty() {
            continue;
        }
        if constant_time_eq(token.as_bytes(), session.token.as_bytes()) {
            if computer_use::is_trust_cooldown_active(&config.computer_use, now) {
                return Err("trust_cooldown_active");
            }
            if session.expires_at_epoch.is_some_and(|exp| now >= exp) {
                return Err("trusted_chat_expired");
            }
            // Sanitized configs drop side-chat tokens whenever the level leaves
            // TrustedChat; this guard also keeps trust off for unsanitized configs.
            let trusted_active = config.computer_use.level == ComputerUseLevel::TrustedChat;
            return Ok(computer_use::AuthContext {
                trusted_active,
                chat_label: Some(session.label.clone()),
            });
        }
    }
    Err("unauthorized")
}

/// Pure JSON-RPC 2.0 MCP router (supports `initialize`, `ping`, `tools/list`,
/// `tools/call`). Notifications without an `id` return `None`.
#[cfg(test)]
pub fn handle_jsonrpc(request: &Value, config: &Config) -> Option<Value> {
    handle_jsonrpc_with_auth(request, config, &computer_use::AuthContext::default())
}

#[cfg(test)]
pub fn handle_jsonrpc_with_auth(
    request: &Value,
    config: &Config,
    auth: &computer_use::AuthContext,
) -> Option<Value> {
    handle_jsonrpc_with_live_config(request, &|| config.clone(), auth)
}

pub fn handle_jsonrpc_with_live_config(
    request: &Value,
    config_provider: &dyn Fn() -> Config,
    auth: &computer_use::AuthContext,
) -> Option<Value> {
    let config = config_provider();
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
                let live_file_cfg = || config_provider().file_access;
                let outcome = file_bridge::call_tool_with_live_config(
                    name,
                    &args,
                    &config.file_access,
                    &live_file_cfg,
                );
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
                let live_comp_cfg = || config_provider().computer_use;
                let outcome = computer_use::call_tool_with_live_config(
                    name,
                    &args,
                    &config.computer_use,
                    auth,
                    &live_comp_cfg,
                );
                id.map(|id| match outcome {
                    Ok(computer_use::ToolOutput::Text(text)) => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "isError": false
                        }
                    }),
                    Ok(computer_use::ToolOutput::ImagePngBase64 { png_base64, note }) => {
                        let mut content = vec![json!({
                            "type": "image",
                            "data": png_base64,
                            "mimeType": "image/png"
                        })];
                        if let Some(note) = note {
                            content.push(json!({ "type": "text", "text": note }));
                        }
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "content": content,
                                "isError": false
                            }
                        })
                    }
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

    const TEST_TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const TEST_SESSION: &str = "fedcba9876543210fedcba9876543210";

    fn spawn_test_server(config: Config) -> (u16, Arc<AtomicBool>, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral");
        let port = listener.local_addr().expect("local addr").port();
        // Deliberately mirror production: non-blocking listener, blocking accepted stream.
        listener.set_nonblocking(true).expect("set nonblocking");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_clone = stop.clone();
        let handle = thread::spawn(move || {
            while !stop_clone.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        stream.set_nonblocking(false).expect("clear nonblocking");
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                        let cfg = config.clone();
                        let s_flag = stop_clone.clone();
                        thread::spawn(move || {
                            serve_connection(
                                stream,
                                move || cfg.clone(),
                                port,
                                TEST_TOKEN,
                                TEST_SESSION,
                                &s_flag,
                            );
                        });
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });
        (port, stop, handle)
    }

    fn send_raw(port: u16, req: &[u8]) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
        stream.write_all(req).expect("write");
        stream.flush().expect("flush");
        let mut out = String::new();
        stream.read_to_string(&mut out).expect("read");
        out
    }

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
    fn chunked_decoder_handles_extensions_and_leftover() {
        let raw = b"5;ext=1\r\nhello\r\n6\r\n world\r\n0\r\nX-Trailer: ok\r\n\r\nNEXT";
        let mut buf = Vec::new();
        let mut cursor = io::Cursor::new(&raw[..]);
        let decoded = decode_chunked_body(&mut cursor, &mut buf, 1024).expect("decode");
        assert_eq!(decoded, b"hello world");
        assert_eq!(buf, b"NEXT");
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

    #[test]
    fn capability_token_auth_respects_expiry_and_cooldown() {
        let mut cfg = Config::default();
        cfg.computer_use
            .trusted_chats
            .push(crate::config::TrustedChatSession {
                id: "c1".into(),
                label: "Side chat".into(),
                token: "cap-secret-token".into(),
                expiry: crate::config::TrustedExpiry::Minutes30,
                created_at_epoch: 1000,
                expires_at_epoch: Some(2800),
            });
        // Unsanitized config at level Off grants no computer-use trust.
        let off = authenticate_token(Some("cap-secret-token"), TEST_TOKEN, &cfg, 1500)
            .expect("cap token authenticates at level Off");
        assert!(!off.trusted_active);

        cfg.computer_use.level = ComputerUseLevel::TrustedChat;
        let ok = authenticate_token(Some("cap-secret-token"), TEST_TOKEN, &cfg, 1500)
            .expect("valid cap token");
        assert!(ok.trusted_active);
        assert_eq!(ok.chat_label.as_deref(), Some("Side chat"));

        assert_eq!(
            authenticate_token(Some("cap-secret-token"), TEST_TOKEN, &cfg, 2800),
            Err("trusted_chat_expired")
        );

        cfg.computer_use.trust_cooldown_until = Some(2000);
        assert_eq!(
            authenticate_token(Some("cap-secret-token"), TEST_TOKEN, &cfg, 1500),
            Err("trust_cooldown_active")
        );
    }

    #[test]
    fn tcp_flow_initialize_notify_list_and_read_over_keepalive() {
        let dir = file_bridge::safe_test_dir("mcp-it");
        let root = std::fs::canonicalize(&dir).expect("canon");
        let root_str = file_bridge::clean_display_path(&root);
        std::fs::write(root.join("note.txt"), "hello-tunnel").expect("write");

        let mut cfg = Config::default();
        cfg.file_access.level = FileAccessLevel::ReadOnly;
        cfg.file_access.allowed_folders.push(root_str.clone());
        let (port, stop, handle) = spawn_test_server(cfg);

        let init_body = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": MCP_PROTOCOL_VERSION }
        })
        .to_string();
        let notif_body = json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        })
        .to_string();
        let list_body =
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}).to_string();
        let read_body = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "fs_read_file",
                "arguments": { "root": root_str, "path": "note.txt" }
            }
        })
        .to_string();

        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
        let batch = format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {TEST_TOKEN}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\n\r\n{init_body}\
             POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {TEST_TOKEN}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{notif_body}\
             POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {TEST_TOKEN}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{list_body}\
             POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {TEST_TOKEN}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{read_body}",
            init_body.len(),
            notif_body.len(),
            list_body.len(),
            read_body.len(),
        );
        stream.write_all(batch.as_bytes()).expect("write batch");
        stream.flush().expect("flush");
        let mut resp = String::new();
        stream.read_to_string(&mut resp).expect("read batch");

        assert!(resp.contains("HTTP/1.1 200 OK"), "resp={resp}");
        assert!(resp.contains(&format!("Mcp-Session-Id: {TEST_SESSION}")));
        assert!(resp.contains("HTTP/1.1 202 Accepted"));
        assert!(resp.contains("fs_read_file"));
        assert!(resp.contains("hello-tunnel"));

        stop.store(true, Ordering::SeqCst);
        let _ = handle.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tcp_cloudflare_forwarded_headers_chunked_and_100_continue() {
        let (port, stop, handle) = spawn_test_server(Config::default());
        let body = json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "initialize",
            "params": { "protocolVersion": MCP_PROTOCOL_VERSION }
        })
        .to_string();
        let extra = format!("X-Cf-Extra: {}\r\n", "a".repeat(7000));
        let chunked_req = format!(
            "POST /mcp HTTP/1.1\r\n\
             Host: risks-herald-eminem-enquiries.trycloudflare.com\r\n\
             X-Forwarded-For: 203.0.113.10\r\n\
             X-Forwarded-Proto: https\r\n\
             CF-Connecting-IP: 203.0.113.10\r\n\
             CF-Ray: 8f1234567890abcd-FRA\r\n\
             {extra}\
             Authorization: bearer {TEST_TOKEN}\r\n\
             Content-Type: application/json\r\n\
             Accept: application/json, text/event-stream\r\n\
             Transfer-Encoding: chunked\r\n\
             Connection: close\r\n\r\n\
             {:x}\r\n{body}\r\n0\r\n\r\n",
            body.len()
        );
        let resp = send_raw(port, chunked_req.as_bytes());
        assert!(resp.starts_with("HTTP/1.1 200 OK"), "resp={resp}");
        assert!(resp.contains("rusty-muse-local-mcp"));
        assert!(resp.contains(&format!("Mcp-Session-Id: {TEST_SESSION}")));

        // Expect: 100-continue handshake
        let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        s.set_read_timeout(Some(Duration::from_secs(5))).ok();
        let head = format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {TEST_TOKEN}\r\nContent-Type: application/json\r\nExpect: 100-continue\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        s.write_all(head.as_bytes()).expect("write head");
        s.flush().expect("flush");
        let mut interim = [0u8; 64];
        let n = s.read(&mut interim).expect("read 100");
        assert!(String::from_utf8_lossy(&interim[..n]).starts_with("HTTP/1.1 100 Continue"));
        s.write_all(body.as_bytes()).expect("write body");
        s.flush().expect("flush");
        let mut final_resp = String::new();
        s.read_to_string(&mut final_resp).expect("read final");
        assert!(final_resp.starts_with("HTTP/1.1 200 OK"));

        stop.store(true, Ordering::SeqCst);
        let _ = handle.join();
    }

    // A-17: ambiguous framing is a request smuggling vector, so both a body that
    // carries Transfer-Encoding and Content-Length and one with two different
    // Content-Length values must be refused before any JSON-RPC runs.
    #[test]
    fn tcp_ambiguous_body_framing_is_refused() {
        let (port, stop, handle) = spawn_test_server(Config::default());

        let te_and_cl = send_raw(
            port,
            format!(
                "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {TEST_TOKEN}\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nContent-Length: 5\r\nConnection: close\r\n\r\n2\r\n{{}}\r\n0\r\n\r\n"
            )
            .as_bytes(),
        );
        assert!(te_and_cl.starts_with("HTTP/1.1 400"), "resp={te_and_cl}");

        let two_lengths = send_raw(
            port,
            format!(
                "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {TEST_TOKEN}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nContent-Length: 3\r\nConnection: close\r\n\r\n{{}} "
            )
            .as_bytes(),
        );
        assert!(
            two_lengths.starts_with("HTTP/1.1 400"),
            "resp={two_lengths}"
        );

        stop.store(true, Ordering::SeqCst);
        let _ = handle.join();
    }

    // A-18: JSON-RPC batches are not supported and must say so explicitly.
    #[test]
    fn tcp_batch_request_is_refused_with_invalid_request() {
        let (port, stop, handle) = spawn_test_server(Config::default());
        let batch = r#"[{"jsonrpc":"2.0","id":1,"method":"ping"}]"#;
        let resp = send_raw(
            port,
            format!(
                "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {TEST_TOKEN}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{batch}",
                batch.len()
            )
            .as_bytes(),
        );
        assert!(resp.starts_with("HTTP/1.1 400"), "resp={resp}");
        assert!(resp.contains("-32600"), "resp={resp}");

        stop.store(true, Ordering::SeqCst);
        let _ = handle.join();
    }

    #[test]
    fn tcp_methods_and_security_rejections_return_explicit_http_codes() {
        let (port, stop, handle) = spawn_test_server(Config::default());

        let wrong_token = send_raw(
            port,
            format!(
                "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer wrong\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
            )
            .as_bytes(),
        );
        assert!(wrong_token.starts_with("HTTP/1.1 401 Unauthorized"));

        let bad_host = send_raw(
            port,
            b"POST /mcp HTTP/1.1\r\nHost: attacker.example\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
        );
        assert!(bad_host.starts_with("HTTP/1.1 403 Forbidden"));
        assert!(bad_host.contains("invalid_host"));

        let origin = send_raw(
            port,
            format!(
                "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\nAuthorization: Bearer {TEST_TOKEN}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
            )
            .as_bytes(),
        );
        assert!(origin.starts_with("HTTP/1.1 403 Forbidden"));
        assert!(origin.contains("origin_rejected"));

        let opts = send_raw(
            port,
            format!("OPTIONS /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        );
        assert!(opts.starts_with("HTTP/1.1 204 No Content"));

        let head = send_raw(
            port,
            format!(
                "HEAD /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {TEST_TOKEN}\r\nConnection: close\r\n\r\n"
            )
            .as_bytes(),
        );
        assert!(head.starts_with("HTTP/1.1 200 OK"));

        let get = send_raw(
            port,
            format!(
                "GET /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {TEST_TOKEN}\r\nConnection: close\r\n\r\n"
            )
            .as_bytes(),
        );
        assert!(get.starts_with("HTTP/1.1 405 Method Not Allowed"));

        let del = send_raw(
            port,
            format!(
                "DELETE /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {TEST_TOKEN}\r\nConnection: close\r\n\r\n"
            )
            .as_bytes(),
        );
        assert!(del.starts_with("HTTP/1.1 405 Method Not Allowed"));

        let wrong_path = send_raw(
            port,
            format!("POST /other HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        );
        assert!(wrong_path.starts_with("HTTP/1.1 404 Not Found"));

        stop.store(true, Ordering::SeqCst);
        let _ = handle.join();
    }

    #[test]
    fn bearer_prefix_check_survives_non_ascii_headers() {
        // A-09: slicing the first seven bytes cut through a character and
        // panicked the connection thread.
        assert_eq!(extract_bearer_token(Some("Beareü x")), None);
        assert_eq!(extract_bearer_token(Some("Bearerü x")), None);
        assert_eq!(extract_bearer_token(Some("üüüü")), None);
        assert_eq!(extract_bearer_token(Some("bearer abc")), Some("abc"));
        assert_eq!(extract_bearer_token(Some("BEARER  abc ")), Some("abc"));
        assert_eq!(extract_bearer_token(Some("Basic abc")), None);
        assert_eq!(extract_bearer_token(None), None);
    }

    #[test]
    fn bearer_token_is_found_only_after_a_bearer_prefix() {
        // Feature: beta5-audit-fixes, Property 5: Text helpers never panic on arbitrary Unicode
        // **Validates: Requirements 5.2**
        use crate::test_support::{for_each_case, ITERATIONS, SEEDS};
        const PREFIXES: [&str; 5] = ["bearer ", "Bearer ", "BEARER ", "Beare", ""];
        for_each_case(&SEEDS, ITERATIONS, |rng| {
            let body = rng.any_string(12);
            let header = if rng.coin() {
                let prefix = rng.pick(&PREFIXES);
                format!("{prefix}{body}")
            } else {
                body
            };
            let found = extract_bearer_token(Some(&header));
            let first_seven: String = header.trim().chars().take(7).collect();
            let has_prefix = first_seven.eq_ignore_ascii_case("bearer ");
            if found.is_some() {
                assert!(
                    has_prefix,
                    "token found in {header:?} without a bearer prefix"
                );
            }
            if has_prefix {
                assert!(
                    found.is_some(),
                    "bearer prefix in {header:?} was not recognised"
                );
            }
        });
    }

    #[test]
    fn slow_header_trickle_and_stop_flag_terminate_connection_bounded() {
        // Sub-test 1: trickling 1 byte every 45 ms must hit the overall header
        // deadline and return HTTP 408 instead of resetting a per-read timer.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind slow test");
        let port = listener.local_addr().expect("addr").port();
        let stop = Arc::new(AtomicBool::new(false));
        let server_stop = stop.clone();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
            let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
            serve_connection_with_timeout(
                stream,
                Config::default,
                port,
                TEST_TOKEN,
                "sess-slow",
                &server_stop,
                Duration::from_millis(250),
            );
        });

        let mut client = TcpStream::connect(("127.0.0.1", port)).expect("connect slow");
        let _ = client.set_read_timeout(Some(Duration::from_millis(45)));
        let mut reply = String::new();
        let mut rx = [0u8; 512];
        for byte in b"POST /mcp HTTP/1.1\r\n" {
            if client.write_all(&[*byte]).is_err() {
                break;
            }
            let _ = client.flush();
            match client.read(&mut rx) {
                Ok(0) => break,
                Ok(n) => {
                    reply.push_str(&String::from_utf8_lossy(&rx[..n]));
                    if reply.starts_with("HTTP/1.1 408") {
                        break;
                    }
                }
                Err(err) if is_retryable_read_err(err.kind()) => {}
                Err(_) => break,
            }
        }
        let _ = client.shutdown(std::net::Shutdown::Write);
        if !reply.starts_with("HTTP/1.1 408") {
            let _ = client.set_read_timeout(Some(Duration::from_millis(500)));
            let _ = client.read_to_string(&mut reply);
        }
        let _ = server.join();
        assert!(
            reply.starts_with("HTTP/1.1 408"),
            "slow header trickle must hit 408 deadline, got: {reply:?}"
        );

        // Sub-test 2: setting stop_flag must interrupt an active slow reader.
        let listener2 = TcpListener::bind("127.0.0.1:0").expect("bind stop test");
        let port2 = listener2.local_addr().expect("addr2").port();
        let stop2 = Arc::new(AtomicBool::new(false));
        let server_stop2 = stop2.clone();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let server2 = thread::spawn(move || {
            let (stream, _) = listener2.accept().expect("accept2");
            let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
            let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
            serve_connection_with_timeout(
                stream,
                Config::default,
                port2,
                TEST_TOKEN,
                "sess-stop",
                &server_stop2,
                Duration::from_secs(10),
            );
            let _ = done_tx.send(());
        });

        let mut client2 = TcpStream::connect(("127.0.0.1", port2)).expect("connect stop");
        client2.write_all(b"PO").expect("write partial");
        let _ = client2.flush();
        thread::sleep(Duration::from_millis(50));
        stop2.store(true, Ordering::SeqCst);
        let stopped_in_time = done_rx.recv_timeout(Duration::from_millis(700)).is_ok();
        drop(client2);
        let _ = server2.join();
        assert!(
            stopped_in_time,
            "stop_flag must interrupt an active slow reader"
        );
    }

    // A16-04: oversized Content-Length with Expect: 100-continue must return
    // 413 immediately without sending 100 Continue.
    #[test]
    fn oversized_content_length_with_expect_continue_gets_413_without_100_continue() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind 413 expect test");
        let port = listener.local_addr().expect("addr").port();
        let stop = Arc::new(AtomicBool::new(false));
        let server_stop = stop.clone();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
            serve_connection(
                stream,
                Config::default,
                port,
                TEST_TOKEN,
                "sess-413",
                &server_stop,
            );
        });

        let mut client = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        let _ = client.set_read_timeout(Some(Duration::from_secs(2)));
        let req = format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {TEST_TOKEN}\r\nExpect: 100-continue\r\nContent-Length: 20000000\r\n\r\n"
        );
        client.write_all(req.as_bytes()).expect("write request");
        let _ = client.flush();

        let mut reply = String::new();
        let _ = client.read_to_string(&mut reply);
        drop(client);
        let _ = server.join();
        assert!(
            !reply.contains("100 Continue"),
            "oversized request must not receive 100 Continue, got: {reply:?}"
        );
        assert!(
            reply.starts_with("HTTP/1.1 413"),
            "oversized request must receive 413 immediately, got: {reply:?}"
        );
    }

    #[test]
    fn empty_or_whitespace_tokens_never_authenticate() {
        let mut cfg = Config::default();
        cfg.computer_use.level = ComputerUseLevel::TrustedChat;
        cfg.computer_use
            .trusted_chats
            .push(crate::config::TrustedChatSession {
                id: "unhydrated".to_string(),
                label: "Unhydrated".to_string(),
                token: String::new(),
                expiry: crate::config::TrustedExpiry::Forever,
                created_at_epoch: 100,
                expires_at_epoch: None,
            });
        cfg.computer_use
            .trusted_chats
            .push(crate::config::TrustedChatSession {
                id: "active".to_string(),
                label: "Active".to_string(),
                token: "valid-side-chat-token-0123456789abcdef".to_string(),
                expiry: crate::config::TrustedExpiry::Forever,
                created_at_epoch: 100,
                expires_at_epoch: None,
            });

        assert_eq!(
            authenticate_token(Some(""), TEST_TOKEN, &cfg, 200),
            Err("unauthorized")
        );
        assert_eq!(
            authenticate_token(Some("   "), TEST_TOKEN, &cfg, 200),
            Err("unauthorized")
        );
        assert_eq!(
            authenticate_token(Some(""), "", &Config::default(), 200),
            Err("unauthorized")
        );
        let active = authenticate_token(
            Some("valid-side-chat-token-0123456789abcdef"),
            TEST_TOKEN,
            &cfg,
            200,
        );
        assert!(active.is_ok());
    }
}
