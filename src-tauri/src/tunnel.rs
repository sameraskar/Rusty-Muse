//! Optional built-in Cloudflare quick tunnel manager (`cloudflared`).
//!
//! Disabled by default: zero download, zero listener, and zero subprocess
//! until the user explicitly enables it inside Rusty Options while the local
//! MCP bridge is active.
//!
//! Security properties:
//! - Downloads official `cloudflared` release binary pinned to exact version,
//!   byte size, and FIPS 180-4 SHA-256 checksum (verified before rename/exec).
//! - Passes `--http-host-header 127.0.0.1:<port>` so the local MCP server
//!   receives the loopback Host header (and also accepts tunnel Host with a
//!   valid 256-bit bearer token).
//! - Health-checks MCP `initialize` through the public tunnel URL before
//!   reporting `ready`; passes the bearer token via `curl --config -` stdin
//!   only (never on the command line, never in temp files, never in logs).
//! - Stops immediately on kill switch, bridge disable, or app quit.

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Manager};

use crate::state::AppCore;
use crate::{audit, mcp_server, options};

pub const PINNED_VERSION: &str = "2026.12.2";
const MCP_PROTOCOL_VERSION: &str = "2025-03-26";
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, Copy)]
pub struct ArtifactSpec {
    pub url: &'static str,
    pub filename: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

#[cfg(windows)]
pub const ARTIFACT: ArtifactSpec = ArtifactSpec {
    url: "https://github.com/cloudflare/cloudflared/releases/download/2026.12.2/cloudflared-windows-amd64.exe",
    filename: "cloudflared-2026.12.2.exe",
    size: 56_006_800,
    sha256: "6957105acaf646bd45a85f651057bde93738a7124dc41d6324f8abfe530a7264",
};

#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
pub const ARTIFACT: ArtifactSpec = ArtifactSpec {
    url: "https://github.com/cloudflare/cloudflared/releases/download/2026.12.2/cloudflared-linux-arm64",
    filename: "cloudflared-2026.12.2",
    size: 38_129_246,
    sha256: "4dcab96c353485a9b7f3919c2762f2875560553469460c821a696b6f16e2d947",
};

#[cfg(all(target_os = "linux", not(target_arch = "aarch64")))]
pub const ARTIFACT: ArtifactSpec = ArtifactSpec {
    url: "https://github.com/cloudflare/cloudflared/releases/download/2026.12.2/cloudflared-linux-amd64",
    filename: "cloudflared-2026.12.2",
    size: 40_733_367,
    sha256: "758796d8fdea3c095a6899865e50a7a80b99d12d63a6e0e881ac14dcb1da51c2",
};

#[derive(Debug, Clone, Serialize)]
pub struct TunnelSnapshot {
    pub enabled: bool,
    pub state: String,
    pub binary_installed: bool,
    pub pinned_version: String,
    pub download_percent: u8,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub public_url: Option<String>,
    pub connector_url: Option<String>,
    pub health_ok: bool,
    pub detail: String,
}

#[derive(Debug, Clone)]
struct RuntimeState {
    phase: String,
    public_url: Option<String>,
    connector_url: Option<String>,
    health_ok: bool,
    detail: String,
}

impl Default for RuntimeState {
    fn default() -> Self {
        Self {
            phase: "disabled".to_string(),
            public_url: None,
            connector_url: None,
            health_ok: false,
            detail: "Tunnel is disabled (zero download, zero tunnel).".to_string(),
        }
    }
}

static STATE: Mutex<Option<RuntimeState>> = Mutex::new(None);
static DL_CHILD: Mutex<Option<Child>> = Mutex::new(None);
static TUNNEL_CHILD: Mutex<Option<Child>> = Mutex::new(None);
static CANCEL_FLAG: AtomicBool = AtomicBool::new(false);
static WORKER_ACTIVE: AtomicBool = AtomicBool::new(false);
static DL_BYTES: AtomicU64 = AtomicU64::new(0);
static GENERATION: AtomicU64 = AtomicU64::new(0);

fn set_state(phase: &str, detail: &str, public_url: Option<String>, health_ok: bool) {
    let connector_url = public_url.as_ref().map(|u| format!("{u}/mcp"));
    if let Ok(mut guard) = STATE.lock() {
        *guard = Some(RuntimeState {
            phase: phase.to_string(),
            public_url,
            connector_url,
            health_ok,
            detail: detail.to_string(),
        });
    }
}

fn read_state() -> RuntimeState {
    STATE
        .lock()
        .ok()
        .and_then(|g| g.clone())
        .unwrap_or_default()
}

/// Dedicated app-data folder storing the downloaded `cloudflared` binary.
pub fn tunnel_dir(app: &AppHandle) -> PathBuf {
    let core = app.state::<AppCore>();
    core.paths
        .profile_gpu_on
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("tunnel")
}

pub fn binary_path(app: &AppHandle) -> PathBuf {
    tunnel_dir(app).join(ARTIFACT.filename)
}

pub fn binary_is_installed(app: &AppHandle) -> bool {
    let path = binary_path(app);
    fs::metadata(&path).is_ok_and(|meta| meta.is_file() && meta.len() == ARTIFACT.size)
}

pub fn snapshot(app: &AppHandle) -> TunnelSnapshot {
    let config = app.state::<AppCore>().config_snapshot();
    let rt = read_state();
    let downloaded = DL_BYTES.load(Ordering::Relaxed);
    let pct = if rt.phase == "downloading" && ARTIFACT.size > 0 {
        ((downloaded.saturating_mul(100)) / ARTIFACT.size).min(100) as u8
    } else if rt.phase == "verifying" {
        100
    } else {
        0
    };
    TunnelSnapshot {
        enabled: config.tunnel_enabled,
        state: rt.phase,
        binary_installed: binary_is_installed(app),
        pinned_version: PINNED_VERSION.to_string(),
        download_percent: pct,
        downloaded_bytes: downloaded,
        total_bytes: ARTIFACT.size,
        public_url: rt.public_url,
        connector_url: rt.connector_url,
        health_ok: rt.health_ok,
        detail: rt.detail,
    }
}

/// Pure parser extracting `https://<slug>.trycloudflare.com` from `cloudflared` output.
pub fn parse_trycloudflare_url(line: &str) -> Option<String> {
    let prefix = "https://";
    let mut rest = line;
    while let Some(idx) = rest.find(prefix) {
        let candidate = &rest[idx..];
        let end = candidate
            .find(|ch: char| {
                !ch.is_ascii_alphanumeric() && ch != '-' && ch != '.' && ch != ':' && ch != '/'
            })
            .unwrap_or(candidate.len());
        let url = &candidate[..end];
        if let Some(after) = url.strip_prefix(prefix) {
            let host = after.split('/').next().unwrap_or("");
            if let Some(slug) = host.strip_suffix(".trycloudflare.com") {
                if !slug.is_empty()
                    && !slug.contains('.')
                    && !slug.starts_with('-')
                    && !slug.ends_with('-')
                    && slug.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                {
                    return Some(format!("https://{host}"));
                }
            }
        }
        rest = &candidate[prefix.len()..];
    }
    None
}

fn configure_hidden(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

fn kill_child_slot(slot: &Mutex<Option<Child>>) {
    let taken = slot.lock().ok().and_then(|mut g| g.take());
    if let Some(mut child) = taken {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Stops any active download or `cloudflared` subprocess immediately.
pub fn stop() {
    GENERATION.fetch_add(1, Ordering::SeqCst);
    CANCEL_FLAG.store(true, Ordering::SeqCst);
    kill_child_slot(&DL_CHILD);
    kill_child_slot(&TUNNEL_CHILD);
    DL_BYTES.store(0, Ordering::Relaxed);
    WORKER_ACTIVE.store(false, Ordering::SeqCst);
    set_state(
        "disabled",
        "Tunnel stopped (zero tunnel active).",
        None,
        false,
    );
}

/// Cancels an active download (or stops the tunnel if already starting/running).
pub fn cancel(app: &AppHandle) {
    stop();
    let part = tunnel_dir(app).join(format!("{}.part", ARTIFACT.filename));
    let _ = fs::remove_file(part);
    audit::record(
        "tunnel",
        "cancel",
        "allowed",
        "cloudflared",
        "user cancelled",
    );
    options::notify_changed(app);
}

/// Deletes the downloaded `cloudflared` binary after stopping any running tunnel.
pub fn remove_binary(app: &AppHandle) -> Result<(), String> {
    stop();
    let dir = tunnel_dir(app);
    if dir.exists() {
        fs::remove_dir_all(&dir).map_err(|e| format!("could not remove tunnel folder: {e}"))?;
    }
    set_state(
        "disabled",
        "Tunnel tool removed (zero download, zero tunnel).",
        None,
        false,
    );
    audit::record(
        "tunnel",
        "remove_binary",
        "allowed",
        PINNED_VERSION,
        "deleted local cloudflared binary",
    );
    options::notify_changed(app);
    Ok(())
}

/// Starts the tunnel automatically on bridge start ONLY if the user previously
/// enabled it and the verified binary is already installed.
pub fn start_if_ready(app: &AppHandle) {
    if WORKER_ACTIVE.load(Ordering::SeqCst) {
        return;
    }
    let config = app.state::<AppCore>().config_snapshot();
    if !config.tunnel_enabled || !binary_is_installed(app) {
        return;
    }
    let _ = enable(app);
}

/// Enables the built-in Cloudflare quick tunnel (downloading `cloudflared` on
/// first enable with pinned SHA-256 verification), starts it with the loopback
/// Host header flag, and verifies MCP `initialize` through the public URL.
pub fn enable(app: &AppHandle) -> Result<(), String> {
    let (mcp_running, Some(token)) = mcp_server::status() else {
        return Err(
            "Enable File access (with at least one folder) or Computer use first.".to_string(),
        );
    };
    if !mcp_running {
        return Err(
            "Enable File access (with at least one folder) or Computer use first.".to_string(),
        );
    }
    if WORKER_ACTIVE.swap(true, Ordering::SeqCst) {
        return Ok(());
    }

    let gen = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    CANCEL_FLAG.store(false, Ordering::SeqCst);
    DL_BYTES.store(0, Ordering::Relaxed);
    let port = app.state::<AppCore>().config_snapshot().mcp_port;
    let bin = binary_path(app);
    let dir = tunnel_dir(app);
    let app_clone = app.clone();

    let spawned = thread::Builder::new()
        .name("muse-tunnel".to_string())
        .spawn(move || {
            let outcome = run_worker(&app_clone, gen, &dir, &bin, port, &token);
            if GENERATION.load(Ordering::SeqCst) == gen {
                WORKER_ACTIVE.store(false, Ordering::SeqCst);
                if let Err(reason) = outcome {
                    if !CANCEL_FLAG.load(Ordering::SeqCst) {
                        log::warn!("tunnel worker stopped: {reason}");
                        audit::record("tunnel", "error", "denied", "cloudflared", &reason);
                        set_state("error", &reason, None, false);
                    }
                }
                options::notify_changed(&app_clone);
            }
        });
    if let Err(error) = spawned {
        WORKER_ACTIVE.store(false, Ordering::SeqCst);
        return Err(format!("could not spawn tunnel worker: {error}"));
    }
    Ok(())
}

fn is_stale(gen: u64) -> bool {
    CANCEL_FLAG.load(Ordering::SeqCst) || GENERATION.load(Ordering::SeqCst) != gen
}

fn run_worker(
    app: &AppHandle,
    gen: u64,
    dir: &Path,
    bin: &Path,
    port: u16,
    token: &str,
) -> Result<(), String> {
    if !binary_is_installed_verified(bin) {
        download_and_verify(app, gen, dir, bin)?;
        if is_stale(gen) {
            return Ok(());
        }
    }
    start_and_monitor(app, gen, bin, port, token)
}

fn binary_is_installed_verified(bin: &Path) -> bool {
    let Ok(meta) = fs::metadata(bin) else {
        return false;
    };
    if !meta.is_file() || meta.len() != ARTIFACT.size {
        return false;
    }
    sha256_file(bin).is_ok_and(|hex| hex == ARTIFACT.sha256)
}

fn download_and_verify(app: &AppHandle, gen: u64, dir: &Path, dest: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("could not create tunnel folder: {e}"))?;
    let part = dir.join(format!("{}.part", ARTIFACT.filename));
    let _ = fs::remove_file(&part);

    set_state(
        "downloading",
        &format!("Downloading official cloudflared {}...", PINNED_VERSION),
        None,
        false,
    );
    options::notify_changed(app);
    log::info!(
        "downloading cloudflared {} ({} bytes)",
        PINNED_VERSION,
        ARTIFACT.size
    );

    let child = spawn_download_cmd(&part)?;
    if let Ok(mut guard) = DL_CHILD.lock() {
        *guard = Some(child);
    }

    let mut last_pct: u8 = 255;
    loop {
        if is_stale(gen) {
            kill_child_slot(&DL_CHILD);
            let _ = fs::remove_file(&part);
            return Ok(());
        }
        let bytes = fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        DL_BYTES.store(bytes, Ordering::Relaxed);
        let pct = ((bytes.saturating_mul(100)) / ARTIFACT.size).min(100) as u8;
        if pct != last_pct {
            last_pct = pct;
            options::notify_changed(app);
        }
        let finished = {
            let Ok(mut guard) = DL_CHILD.lock() else {
                return Err("download lock poisoned".to_string());
            };
            match guard.as_mut() {
                Some(c) => match c.try_wait() {
                    Ok(Some(status)) => {
                        let _ = guard.take();
                        Some(status)
                    }
                    Ok(None) => None,
                    Err(e) => {
                        let _ = guard.take();
                        return Err(format!("download wait error: {e}"));
                    }
                },
                None => return Ok(()),
            }
        };
        if let Some(status) = finished {
            if !status.success() {
                let _ = fs::remove_file(&part);
                return Err(format!("cloudflared download failed (exit {status})"));
            }
            break;
        }
        thread::sleep(Duration::from_millis(250));
    }

    if is_stale(gen) {
        let _ = fs::remove_file(&part);
        return Ok(());
    }

    set_state("verifying", "Verifying SHA-256 checksum...", None, false);
    options::notify_changed(app);

    let actual_size = fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    if actual_size != ARTIFACT.size {
        let _ = fs::remove_file(&part);
        return Err(format!(
            "cloudflared size mismatch (expected {}, got {})",
            ARTIFACT.size, actual_size
        ));
    }
    let digest = sha256_file(&part).map_err(|e| {
        let _ = fs::remove_file(&part);
        format!("could not hash cloudflared: {e}")
    })?;
    if digest != ARTIFACT.sha256 {
        let _ = fs::remove_file(&part);
        return Err("cloudflared SHA-256 checksum mismatch; download discarded".to_string());
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = fs::Permissions::from_mode(0o700);
        fs::set_permissions(&part, perms)
            .map_err(|e| format!("could not mark cloudflared executable: {e}"))?;
    }

    if dest.exists() {
        let _ = fs::remove_file(dest);
    }
    fs::rename(&part, dest).map_err(|e| format!("could not install cloudflared: {e}"))?;
    log::info!("cloudflared {} verified and installed", PINNED_VERSION);
    audit::record(
        "tunnel",
        "download_verified",
        "allowed",
        PINNED_VERSION,
        "pinned SHA-256 matched",
    );
    Ok(())
}

fn spawn_download_cmd(part: &Path) -> Result<Child, String> {
    let curl_bin = if cfg!(windows) { "curl.exe" } else { "curl" };
    let mut cmd = Command::new(curl_bin);
    cmd.args(["-fSL", "--retry", "2", "--output"])
        .arg(part)
        .arg(ARTIFACT.url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    configure_hidden(&mut cmd);
    match cmd.spawn() {
        Ok(child) => Ok(child),
        Err(curl_err) => {
            #[cfg(target_os = "linux")]
            {
                let mut wget = Command::new("wget");
                wget.args(["-q", "-O"])
                    .arg(part)
                    .arg(ARTIFACT.url)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                wget.spawn().map_err(|wget_err| {
                    format!("neither curl ({curl_err}) nor wget ({wget_err}) is available")
                })
            }
            #[cfg(not(target_os = "linux"))]
            {
                Err(format!("could not run curl.exe: {curl_err}"))
            }
        }
    }
}

fn start_and_monitor(
    app: &AppHandle,
    gen: u64,
    bin: &Path,
    port: u16,
    token: &str,
) -> Result<(), String> {
    set_state(
        "starting",
        "Starting Cloudflare quick tunnel...",
        None,
        false,
    );
    options::notify_changed(app);

    let local_url = format!("http://127.0.0.1:{port}");
    let host_header = format!("127.0.0.1:{port}");
    let mut cmd = Command::new(bin);
    cmd.args([
        "tunnel",
        "--no-autoupdate",
        "--url",
        &local_url,
        "--http-host-header",
        &host_header,
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    configure_hidden(&mut cmd);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("could not launch cloudflared: {e}"))?;
    let stderr = child.stderr.take();
    let stdout = child.stdout.take();
    if let Ok(mut guard) = TUNNEL_CHILD.lock() {
        *guard = Some(child);
    }

    let (tx, rx) = std::sync::mpsc::channel::<String>();
    if let Some(err_stream) = stderr {
        let tx_err = tx.clone();
        thread::spawn(move || {
            for line in BufReader::new(err_stream).lines().map_while(Result::ok) {
                let _ = tx_err.send(line);
            }
        });
    }
    if let Some(out_stream) = stdout {
        let tx_out = tx;
        thread::spawn(move || {
            for line in BufReader::new(out_stream).lines().map_while(Result::ok) {
                let _ = tx_out.send(line);
            }
        });
    }

    let deadline = Instant::now() + Duration::from_secs(45);
    let mut found_url: Option<String> = None;
    while Instant::now() < deadline {
        if is_stale(gen) {
            kill_child_slot(&TUNNEL_CHILD);
            return Ok(());
        }
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(line) => {
                if let Some(url) = parse_trycloudflare_url(&line) {
                    found_url = Some(url);
                    break;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                let exited = TUNNEL_CHILD
                    .lock()
                    .ok()
                    .and_then(|mut g| g.as_mut().and_then(|c| c.try_wait().ok().flatten()));
                if let Some(status) = exited {
                    return Err(format!("cloudflared exited early (status {status})"));
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    let Some(public_url) = found_url else {
        kill_child_slot(&TUNNEL_CHILD);
        return Err("timed out waiting for trycloudflare.com URL".to_string());
    };
    let connector_url = format!("{public_url}/mcp");
    set_state(
        "health_checking",
        "Verifying MCP initialize through tunnel...",
        Some(public_url.clone()),
        false,
    );
    options::notify_changed(app);

    let mut healthy = false;
    for attempt in 1..=8 {
        if is_stale(gen) {
            kill_child_slot(&TUNNEL_CHILD);
            return Ok(());
        }
        match health_check_tunnel(&connector_url, token) {
            Ok(()) => {
                healthy = true;
                break;
            }
            Err(reason) => {
                log::info!("tunnel health check attempt {attempt}/8 failed: {reason}");
                thread::sleep(Duration::from_secs(2));
            }
        }
    }

    if !healthy {
        kill_child_slot(&TUNNEL_CHILD);
        return Err("tunnel started, but MCP initialize health check failed".to_string());
    }

    let host = public_url.strip_prefix("https://").unwrap_or(&public_url);
    log::info!("built-in tunnel ready host={host}");
    audit::record("tunnel", "ready", "allowed", host, "health check passed");
    set_state(
        "ready",
        "Tunnel ready. Quick-tunnel URL changes on restart; no Cloudflare account needed.",
        Some(public_url),
        true,
    );
    options::notify_changed(app);

    // Keep monitoring child lifetime until stopped or killed.
    loop {
        if is_stale(gen) {
            kill_child_slot(&TUNNEL_CHILD);
            return Ok(());
        }
        let exited = TUNNEL_CHILD
            .lock()
            .ok()
            .and_then(|mut g| g.as_mut().and_then(|c| c.try_wait().ok().flatten()));
        if let Some(status) = exited {
            return Err(format!("cloudflared exited unexpectedly (status {status})"));
        }
        thread::sleep(Duration::from_millis(500));
    }
}

/// Calls MCP `initialize` through the public tunnel URL using `curl --config -`
/// so the bearer token is passed via stdin only (never argv, never temp file,
/// never logged).
fn health_check_tunnel(connector_url: &str, token: &str) -> Result<(), String> {
    let curl_bin = if cfg!(windows) { "curl.exe" } else { "curl" };
    let body = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"{MCP_PROTOCOL_VERSION}","capabilities":{{}},"clientInfo":{{"name":"rusty-muse-healthcheck","version":"{}"}}}}}}"#,
        env!("CARGO_PKG_VERSION")
    );
    let mut cmd = Command::new(curl_bin);
    cmd.args([
        "--silent",
        "--show-error",
        "--max-time",
        "10",
        "--config",
        "-",
        "--write-out",
        "\n%{http_code}",
    ])
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    configure_hidden(&mut cmd);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("could not run {curl_bin}: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let safe_url = connector_url.replace(['"', '\r', '\n'], "");
        let safe_tok = token.replace(['"', '\r', '\n'], "");
        let safe_body = body.replace('"', "\\\"");
        let cfg_text = format!(
            "url = \"{safe_url}\"\nrequest = \"POST\"\nheader = \"Authorization: Bearer {safe_tok}\"\nheader = \"Content-Type: application/json\"\nheader = \"Accept: application/json, text/event-stream\"\ndata = \"{safe_body}\"\n"
        );
        stdin
            .write_all(cfg_text.as_bytes())
            .map_err(|e| format!("could not pass health check config: {e}"))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|e| format!("health check wait failed: {e}"))?;
    if !output.status.success() {
        return Err(format!("curl exit {}", output.status));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let (resp_body, code) = match text.rsplit_once('\n') {
        Some((b, c)) => (b, c.trim()),
        None => ("", text.trim()),
    };
    if code != "200" {
        return Err(format!("unexpected HTTP status {code}"));
    }
    if !resp_body.contains("protocolVersion") {
        return Err("response missing protocolVersion".to_string());
    }
    Ok(())
}

// Pure-Rust FIPS 180-4 SHA-256 verifier (zero external crates).
struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

impl Sha256 {
    fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        let deltas = [a, b, c, d, e, f, g, h];
        for (slot, delta) in self.state.iter_mut().zip(deltas) {
            *slot = slot.wrapping_add(delta);
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        while !data.is_empty() {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
    }

    fn finalize_hex(mut self) -> String {
        let bit_len = self.total_len.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            for slot in &mut self.buf[self.buf_len..64] {
                *slot = 0;
            }
            let block = self.buf;
            self.compress(&block);
            self.buf_len = 0;
        }
        for slot in &mut self.buf[self.buf_len..56] {
            *slot = 0;
        }
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        self.compress(&block);
        let mut out = String::with_capacity(64);
        for word in self.state {
            out.push_str(&format!("{word:08x}"));
        }
        out
    }
}

#[cfg(test)]
pub fn sha256_bytes(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    h.finalize_hex()
}

pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65_536];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize_hex())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_nist_vectors() {
        assert_eq!(
            sha256_bytes(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_bytes(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_bytes(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn parse_trycloudflare_url_extracts_valid_hosts_only() {
        let banner = "2026-12-22T18:00:00Z INF |  https://risks-herald-eminem-enquiries.trycloudflare.com  |";
        assert_eq!(
            parse_trycloudflare_url(banner).as_deref(),
            Some("https://risks-herald-eminem-enquiries.trycloudflare.com")
        );
        assert_eq!(
            parse_trycloudflare_url("http://insecure.trycloudflare.com"),
            None
        );
        assert_eq!(parse_trycloudflare_url("https://evil.example.com"), None);
        assert_eq!(
            parse_trycloudflare_url("https://a.b.trycloudflare.com"),
            None
        );
        assert_eq!(
            parse_trycloudflare_url("https://-bad.trycloudflare.com"),
            None
        );
    }

    #[test]
    fn pinned_artifact_metadata_is_well_formed() {
        assert!(ARTIFACT
            .url
            .starts_with("https://github.com/cloudflare/cloudflared/releases/download/2026.12.2/"));
        const { assert!(ARTIFACT.size > 1_000_000) };
        assert_eq!(ARTIFACT.sha256.len(), 64);
        assert!(ARTIFACT
            .sha256
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
    }
}
